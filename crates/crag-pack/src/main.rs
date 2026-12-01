use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use crag_pack_core::approach::{self, Outcome};
use crag_pack_core::dem::Dem;
use crag_pack_core::openbeta::{
    self, AreaRow, AreaSource, AreaTree, DiskCache, HttpSource, MemorySource, RetryPolicy,
};
use crag_pack_core::trails::TrailGraph;
use crag_pack_core::{AreaConfig, osm, packdb};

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
        #[arg(long, default_value = ".crag-pack-cache/openbeta")]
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
    let dem = Dem::load(dem_path)?;
    let extract = osm::read(osm_path)?;
    let graph = TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model);
    let components = graph.component.iter().max().map_or(0, |c| c + 1);
    eprintln!(
        "trail graph: {} nodes, {} edges, {} components; {} parking lots in OSM",
        graph.nodes.len(),
        graph.edges.len(),
        components,
        extract.parkings.len()
    );

    let plan = approach::plan(
        &graph,
        &dem,
        &cfg.approach,
        &cfg.bbox,
        &areas,
        &extract.parkings,
    );
    packdb::write_trails(&mut conn, &graph, &plan)?;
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
    println!(
        "  raster zooms:  {}..={}",
        cfg.raster.min_zoom, cfg.raster.max_zoom
    );
    Ok(())
}
