use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use climbid_data_core::approach::{self, Outcome};
use climbid_data_core::build::{self, BuildOptions};
use climbid_data_core::dem::Dem;
use climbid_data_core::openbeta::{
    self, AreaRow, AreaSource, AreaTree, DiskCache, HttpSource, MemorySource, RetryPolicy,
};
use climbid_data_core::tiles::{Endpoints, FetchPolicy, SourceSpec, TileCache};
use climbid_data_core::trails::TrailGraph;
use climbid_data_core::{AreaConfig, osm, packdb};

/// Build offline climbing packs (climbs, trail graph, approaches, tiles)
/// from `OpenBeta`, OpenStreetMap and USGS data.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate an area config file and print a summary.
    CheckConfig {
        /// Path to an area TOML file, e.g. `areas/devils_lake.toml`.
        path: PathBuf,
    },
    /// Walk the area's `OpenBeta` tree and write its areas and climbs to a
    /// pack database.
    Openbeta {
        /// Path to an area TOML file.
        config: PathBuf,
        /// Database to write (replaced if it exists).
        #[arg(short, long)]
        out: PathBuf,
        /// Directory of cached API responses. Hits skip the network.
        #[arg(long, default_value = ".climbid-data-cache/openbeta")]
        cache_dir: PathBuf,
        /// Never touch the network; fail on any cache miss.
        #[arg(long)]
        offline: bool,
        /// Read areas from a snapshot file (see
        /// `scripts/snapshot_openbeta.py`) instead of the API or cache.
        #[arg(long, conflicts_with = "offline")]
        snapshot: Option<PathBuf>,
    },
    /// Build the trail graph from OSM and elevation data, compute approaches
    /// from parking to every leaf area, and add them to a pack database
    /// written by `openbeta`.
    /// Build a complete pack in one directory: `pack.db` (areas, climbs,
    /// trails, approaches), one tile archive per basemap, and
    /// `manifest.json`. Rebuilds reuse cached API responses and tiles.
    Build {
        /// Path to an area TOML file.
        config: PathBuf,
        /// Directory to write the pack into.
        #[arg(short, long)]
        out_dir: PathBuf,
        /// Read `OpenBeta` areas from a snapshot file instead of the API.
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Use only cached API responses (no `OpenBeta` network access).
        #[arg(long, conflicts_with = "snapshot")]
        offline: bool,
        /// Cache root for API responses (`openbeta/`) and tiles (`tiles/`).
        #[arg(long, default_value = ".climbid-data-cache")]
        cache_dir: PathBuf,
        /// Leave out the basemap tiles.
        #[arg(long)]
        skip_tiles: bool,
        /// Parallel tile downloads (all share one rate limit).
        #[arg(long, default_value_t = 8)]
        workers: usize,
        /// OSM PBF; overrides the config's `[inputs] osm`.
        #[arg(long)]
        osm: Option<PathBuf>,
        /// Elevation `GeoTIFF`; overrides the config's `[inputs] dem`.
        #[arg(long)]
        dem: Option<PathBuf>,
    },
    /// Export a built pack as static data for the web demo (`demo/`):
    /// pack.geojson, areas.json and pack.json.
    ExportWeb {
        /// Pack directory written by `build` (needs pack.db and manifest.json).
        pack_dir: PathBuf,
        /// Directory to write the data files into, e.g. `site/data`.
        #[arg(short, long)]
        out_dir: PathBuf,
    },
    Approaches {
        /// Path to an area TOML file.
        config: PathBuf,
        /// Pack database to update (must already hold the area table).
        #[arg(long)]
        pack: PathBuf,
        /// OSM PBF covering the area's bbox.
        #[arg(long)]
        osm: PathBuf,
        /// Float32 elevation `GeoTIFF` (EPSG:4326) covering the bbox.
        #[arg(long)]
        dem: PathBuf,
        /// Also write the approaches as `GeoJSON`, for checking on a map.
        #[arg(long)]
        geojson: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::CheckConfig { path } => check_config(&path),
        Command::Build {
            config,
            out_dir,
            snapshot,
            offline,
            cache_dir,
            skip_tiles,
            workers,
            osm,
            dem,
        } => build_pack(
            &config,
            out_dir,
            snapshot.as_deref(),
            offline,
            &cache_dir,
            skip_tiles,
            workers,
            osm,
            dem,
        ),
        Command::ExportWeb { pack_dir, out_dir } => {
            let stats = climbid_data_core::web::write(&pack_dir, &out_dir)?;
            println!(
                "wrote {}: {} areas, {} approaches, {} trail segments, {} parking lots",
                out_dir.display(),
                stats.areas,
                stats.approaches,
                stats.trails,
                stats.parking
            );
            Ok(())
        }
        Command::Approaches {
            config,
            pack,
            osm,
            dem,
            geojson,
        } => approaches(&config, &pack, &osm, &dem, geojson.as_deref()),
        Command::Openbeta {
            config,
            out,
            cache_dir,
            offline,
            snapshot,
        } => {
            let cfg = AreaConfig::load(&config)?;
            let tree = if let Some(snapshot) = snapshot {
                let mut src = MemorySource::from_snapshot(&snapshot)?;
                walk(&mut src, &cfg)?
            } else if offline {
                let mut src = DiskCache::<HttpSource>::offline(&cache_dir);
                let tree = walk(&mut src, &cfg)?;
                report_cache(&src);
                tree
            } else {
                let http = HttpSource::new(RetryPolicy::default())?.on_retry(|uuid, why, wait| {
                    eprintln!("  retrying {uuid} after {why}; waiting {wait:?}");
                });
                let mut src = DiskCache::new(&cache_dir, http);
                let tree = walk(&mut src, &cfg)?;
                report_cache(&src);
                tree
            };
            packdb::write(&out, &tree).with_context(|| format!("writing {}", out.display()))?;
            println!(
                "wrote {} areas, {} climbs (max depth {}) to {}",
                tree.areas.len(),
                tree.climbs.len(),
                tree.max_depth,
                out.display()
            );
            Ok(())
        }
    }
}

fn approaches(
    config: &Path,
    pack: &Path,
    osm_path: &Path,
    dem_path: &Path,
    geojson: Option<&Path>,
) -> Result<()> {
    let cfg = AreaConfig::load(config)?;
    let mut conn =
        rusqlite::Connection::open_with_flags(pack, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .with_context(|| format!("opening {}", pack.display()))?;
    let areas = packdb::leaf_areas(&conn)
        .with_context(|| format!("reading leaf areas from {}", pack.display()))?;
    let timer = std::time::Instant::now();
    let mut lap = {
        let mut last = timer;
        move |stage: &str| {
            eprintln!(
                "  {stage:<14} {:>8.1} ms",
                last.elapsed().as_secs_f64() * 1000.0
            );
            last = std::time::Instant::now();
        }
    };
    let dem = Dem::load(dem_path)?;
    lap("read DEM");
    let extract = osm::read(osm_path, Some(&cfg.bbox))?;
    lap("read OSM");
    let graph = TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model);
    lap("build graph");
    let plan = approach::plan(
        &graph,
        &dem,
        &cfg.approach,
        &cfg.bbox,
        &areas,
        &extract.parkings,
    );
    lap("route");
    packdb::write_trails(&mut conn, &graph, &plan)?;
    lap("write tables");
    let components = graph.component.iter().max().map_or(0, |c| c + 1);
    eprintln!(
        "trail graph: {} nodes, {} edges, {} components; {} parking lots in OSM; {:.0} ms total",
        graph.nodes.len(),
        graph.edges.len(),
        components,
        extract.parkings.len(),
        timer.elapsed().as_secs_f64() * 1000.0
    );
    if let Some(path) = geojson {
        std::fs::write(path, approach::to_geojson(&plan).to_string())
            .with_context(|| format!("writing {}", path.display()))?;
    }

    let mut minutes: Vec<f64> = Vec::new();
    let (mut no_trail, mut no_route) = (0, 0);
    for (_, outcome) in &plan.results {
        match outcome {
            Outcome::Found(list) => minutes.push(list[0].seconds / 60.0),
            Outcome::NoTrailNearby => no_trail += 1,
            Outcome::NoRoute => no_route += 1,
        }
    }
    minutes.sort_by(f64::total_cmp);
    let pct = |p: f64| {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        minutes
            .get(((minutes.len() as f64 - 1.0) * p).round() as usize)
            .copied()
            .unwrap_or(f64::NAN)
    };
    println!(
        "approaches for {} of {} leaf areas ({no_trail} no trail within {} m, {no_route} no route)",
        minutes.len(),
        plan.results.len(),
        cfg.approach.max_snap_m
    );
    if !minutes.is_empty() {
        println!(
            "best walk, minutes: median {:.0}, 90th percentile {:.0}, max {:.0}",
            pct(0.5),
            pct(0.9),
            pct(1.0)
        );
    }
    Ok(())
}

fn walk(src: &mut impl AreaSource, cfg: &AreaConfig) -> Result<AreaTree> {
    eprintln!(
        "walking OpenBeta tree for {} from {}",
        cfg.name, cfg.openbeta_root
    );
    let progress = |a: &AreaRow| {
        eprintln!(
            "{}{} ({} climbs)",
            "  ".repeat(a.depth as usize),
            a.name,
            a.total_climbs
        );
    };
    openbeta::walk(src, &cfg.openbeta_root, progress)
        .with_context(|| format!("walking OpenBeta tree from {}", cfg.openbeta_root))
}

fn report_cache<S: AreaSource>(cache: &DiskCache<S>) {
    let (hits, misses) = cache.stats();
    eprintln!("cache: {hits} hits, {misses} fetched");
}

#[allow(clippy::too_many_arguments)] // one per CLI flag
fn build_pack(
    config: &Path,
    out_dir: PathBuf,
    snapshot: Option<&Path>,
    offline: bool,
    cache_dir: &Path,
    skip_tiles: bool,
    workers: usize,
    osm: Option<PathBuf>,
    dem: Option<PathBuf>,
) -> Result<()> {
    let cfg = AreaConfig::load(config)?;
    let osm = osm
        .or_else(|| cfg.inputs.osm.clone())
        .context("no OSM input: set [inputs] osm in the config or pass --osm")?;
    let dem = dem
        .or_else(|| cfg.inputs.dem.clone())
        .context("no elevation input: set [inputs] dem in the config or pass --dem")?;
    let openbeta_cache = cache_dir.join("openbeta");

    let (mut source, openbeta_input): (Box<dyn AreaSource>, String) = if let Some(path) = snapshot {
        let (sha, _) =
            build::sha256_file(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        (
            Box::new(MemorySource::from_snapshot(path)?),
            format!("snapshot {name} sha256:{sha}"),
        )
    } else if offline {
        (
            Box::new(DiskCache::<HttpSource>::offline(&openbeta_cache)),
            "api.openbeta.io responses from cache".into(),
        )
    } else {
        let http = HttpSource::new(RetryPolicy::default())?.on_retry(|uuid, why, wait| {
            eprintln!("  retrying {uuid} after {why}; waiting {wait:?}");
        });
        (
            Box::new(DiskCache::new(&openbeta_cache, http)),
            "api.openbeta.io responses from cache".into(),
        )
    };
    let opts = BuildOptions {
        out_dir,
        osm,
        dem,
        openbeta_input,
        tile_cache: TileCache::new(cache_dir.join("tiles")),
        endpoints: Endpoints::default(),
        fetch: FetchPolicy {
            workers,
            ..FetchPolicy::default()
        },
        skip_tiles,
    };
    let manifest = build::build(&cfg, source.as_mut(), &opts, &|line| eprintln!("{line}"))?;
    let s = &manifest.stats;
    println!(
        "{}: {} areas, {} climbs, approaches for {} of {} leaf areas, {} files",
        manifest.pack_id,
        s.areas,
        s.climbs,
        s.areas_with_approach,
        s.leaf_areas,
        manifest.files.len()
    );
    for f in &manifest.files {
        println!(
            "  {:<18} {:>12} bytes  sha256:{}",
            f.path,
            f.bytes,
            &f.sha256[..16]
        );
    }
    Ok(())
}

fn check_config(path: &Path) -> Result<()> {
    let cfg = AreaConfig::load(path)?;
    let b = cfg.bbox;
    println!("{} ({})", cfg.name, cfg.slug);
    println!("  openbeta root: {}", cfg.openbeta_root);
    println!(
        "  bbox:          S {} W {} N {} E {}",
        b.south(),
        b.west(),
        b.north(),
        b.east()
    );
    for (label, input) in [("osm", &cfg.inputs.osm), ("dem", &cfg.inputs.dem)] {
        match input {
            Some(p) if p.exists() => println!("  {label:<14} {}", p.display()),
            Some(p) => println!("  {label:<14} {} (missing)", p.display()),
            None => println!("  {label:<14} (not set)"),
        }
    }
    for b in &cfg.basemaps {
        let sources: Vec<String> = b
            .sources
            .iter()
            .map(|s| {
                let (lo, hi) = s.zooms();
                match s {
                    SourceSpec::UsgsXyz { service, .. } => format!("{service} z{lo}-{hi}"),
                    SourceSpec::Naip { .. } => format!("NAIP z{lo}-{hi}"),
                }
            })
            .collect();
        println!("  basemap {:<6} {}", b.name, sources.join(", "));
    }
    Ok(())
}
