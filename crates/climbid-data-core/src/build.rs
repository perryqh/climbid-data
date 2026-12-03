//! `climbid-data build`: everything for one area, in one directory.
//!
//! ```text
//! <out>/pack.db           areas, climbs, search index, trail graph, approaches
//! <out>/<basemap>.pmtiles one raster archive per configured basemap
//! <out>/manifest.json     what's inside, where it came from, checksums
//! ```
//!
//! Builds are reproducible: given the same inputs (snapshot or cached API
//! responses, OSM and DEM files, cached tiles) every output file is
//! byte-identical, so the manifest's checksums are too. Nothing records the
//! wall-clock time.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::approach::{self, Outcome};
use crate::config::{ApproachConfig, AreaConfig};
use crate::dem::{Dem, DemError};
use crate::openbeta::{self, AreaSource, OpenBetaError};
use crate::osm::{self, OsmError};
use crate::packdb::{self, PackDbError};
use crate::tiles::{self, BasemapConfig, Endpoints, FetchPolicy, TileCache, TilesError};
use crate::trails::TrailGraph;

/// Bump when the pack's layout or table schemas change incompatibly.
///
/// Written to `manifest.json` and to `pack_meta.schema_version` in pack.db.
/// The tables for each version are published in `schema/pack-v<N>.sql`.
pub const PACK_SCHEMA_VERSION: u32 = 1;

pub struct BuildOptions {
    pub out_dir: PathBuf,
    pub osm: PathBuf,
    pub dem: PathBuf,
    /// Describes where `OpenBeta` data came from, for the manifest (e.g. the
    /// snapshot file and its checksum).
    pub openbeta_input: String,
    pub tile_cache: TileCache,
    pub endpoints: Endpoints,
    pub fetch: FetchPolicy,
    /// Leave basemaps out (no network needed for tiles).
    pub skip_tiles: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    OpenBeta(#[from] OpenBetaError),
    #[error(transparent)]
    PackDb(#[from] PackDbError),
    #[error(transparent)]
    Osm(#[from] OsmError),
    #[error(transparent)]
    Dem(#[from] DemError),
    #[error(transparent)]
    Tiles(#[from] TilesError),
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error(
        "basemap {basemap}: {count} tiles could not be fetched (first: {first}); \
         rerun to retry them, cached tiles are kept"
    )]
    TilesFailed {
        basemap: String,
        count: usize,
        first: String,
    },
    #[error(
        "basemap {basemap}: source {source_key} returned no tiles ({missing} not found); \
         the service may be retired or misconfigured"
    )]
    SourceEmpty {
        basemap: String,
        source_key: String,
        missing: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub pack_id: String,
    pub name: String,
    pub generator: String,
    /// [west, south, east, north]
    pub bbox: [f64; 4],
    pub inputs: Inputs,
    pub files: Vec<FileEntry>,
    pub stats: Stats,
    pub attribution: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inputs {
    pub openbeta_root: String,
    pub openbeta: String,
    pub osm: FileRef,
    pub dem: FileRef,
    pub basemaps: Vec<BasemapConfig>,
    pub approach: ApproachSettings,
}

/// The approach settings that shaped this pack's routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApproachSettings {
    pub max_snap_m: f64,
    pub parkings_per_area: usize,
    pub speed_model: String,
    pub off_trail_factor: f64,
}

impl From<&ApproachConfig> for ApproachSettings {
    fn from(a: &ApproachConfig) -> Self {
        Self {
            max_snap_m: a.max_snap_m,
            parkings_per_area: a.parkings_per_area,
            speed_model: format!("{:?}", a.speed_model).to_lowercase(),
            off_trail_factor: a.off_trail_factor,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub kind: String,
    pub sha256: String,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tiles: Option<TileInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileInfo {
    pub basemap: String,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub tiles: u64,
    /// Tiles inside the bbox the upstream server doesn't have.
    pub missing: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub areas: usize,
    pub climbs: usize,
    pub leaf_areas: usize,
    pub areas_with_approach: usize,
    pub trail_edges: usize,
    pub parking_lots: usize,
}

/// SHA-256 of a file, streamed.
///
/// # Errors
/// Returns an error if the file cannot be read.
pub fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let hex = hasher.finalize().iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
        s
    });
    Ok((hex, total))
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> BuildError + '_ {
    move |source| BuildError::Io {
        path: path.display().to_string(),
        source,
    }
}

fn file_ref(path: &Path) -> Result<FileRef, BuildError> {
    let (sha256, bytes) = sha256_file(path).map_err(io_err(path))?;
    Ok(FileRef {
        name: path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        sha256,
        bytes,
    })
}

struct TrailCounts {
    leaf_areas: usize,
    with_approach: usize,
    edges: usize,
    parking_lots: usize,
}

/// Builds the trail graph and approaches and adds them to `pack.db`.
fn add_trails(
    cfg: &AreaConfig,
    db_path: &Path,
    opts: &BuildOptions,
    log: &(dyn Fn(&str) + Sync),
) -> Result<TrailCounts, BuildError> {
    log("Trails: reading OSM and elevation");
    let dem = Dem::load(&opts.dem)?;
    let extract = osm::read(&opts.osm, Some(&cfg.bbox))?;
    let graph = TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model);
    let mut conn = Connection::open(db_path).map_err(PackDbError::from)?;
    let areas = packdb::leaf_areas(&conn)?;
    let plan = approach::plan(
        &graph,
        &dem,
        &cfg.approach,
        &cfg.bbox,
        &areas,
        &extract.parkings,
    );
    packdb::write_trails(&mut conn, &graph, &plan)?;
    let with_approach = plan
        .results
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Found(_)))
        .count();
    log(&format!(
        "  {} trail edges; approaches for {with_approach} of {} leaf areas",
        graph.edges.len(),
        areas.len()
    ));
    Ok(TrailCounts {
        leaf_areas: areas.len(),
        with_approach,
        edges: graph.edges.len(),
        parking_lots: plan.pois.len(),
    })
}

/// Builds the whole pack. `log` receives one-line progress messages.
///
/// # Errors
/// Returns the first failure; outputs written so far are left in place.
///
/// # Panics
/// Never: the manifest is plain data that always serializes.
pub fn build(
    cfg: &AreaConfig,
    source: &mut dyn AreaSource,
    opts: &BuildOptions,
    log: &(dyn Fn(&str) + Sync),
) -> Result<Manifest, BuildError> {
    std::fs::create_dir_all(&opts.out_dir).map_err(io_err(&opts.out_dir))?;
    let db_path = opts.out_dir.join("pack.db");

    log(&format!(
        "OpenBeta: walking {} from {}",
        cfg.name, cfg.openbeta_root
    ));
    let tree = openbeta::walk(source, &cfg.openbeta_root, |_| {})?;
    packdb::write(&db_path, &tree)?;
    log(&format!(
        "  {} areas, {} climbs",
        tree.areas.len(),
        tree.climbs.len()
    ));

    let trails = add_trails(cfg, &db_path, opts, log)?;

    let mut files = vec![FileEntry {
        path: "pack.db".into(),
        kind: "database".into(),
        sha256: String::new(),
        bytes: 0,
        tiles: None,
    }];
    let mut attribution = vec![
        "OpenBeta contributors (CC0)".to_owned(),
        "\u{a9} OpenStreetMap contributors (ODbL 1.0)".to_owned(),
        "USGS 3D Elevation Program".to_owned(),
    ];
    if opts.skip_tiles {
        log("Tiles: skipped");
    } else {
        for basemap in &cfg.basemaps {
            files.push(build_basemap(cfg, basemap, opts, log)?);
            for src in &basemap.sources {
                let a = src.attribution().to_owned();
                if !attribution.contains(&a) {
                    attribution.push(a);
                }
            }
        }
    }
    // Checksum the database last, after every table is written.
    let (sha, bytes) = sha256_file(&db_path).map_err(io_err(&db_path))?;
    files[0].sha256 = sha;
    files[0].bytes = bytes;

    let manifest = Manifest {
        schema_version: PACK_SCHEMA_VERSION,
        pack_id: cfg.slug.clone(),
        name: cfg.name.clone(),
        generator: concat!("climbid-data ", env!("CARGO_PKG_VERSION")).to_owned(),
        bbox: [
            cfg.bbox.west(),
            cfg.bbox.south(),
            cfg.bbox.east(),
            cfg.bbox.north(),
        ],
        inputs: Inputs {
            openbeta_root: cfg.openbeta_root.clone(),
            openbeta: opts.openbeta_input.clone(),
            osm: file_ref(&opts.osm)?,
            dem: file_ref(&opts.dem)?,
            basemaps: if opts.skip_tiles {
                Vec::new()
            } else {
                cfg.basemaps.clone()
            },
            approach: (&cfg.approach).into(),
        },
        files,
        stats: Stats {
            areas: tree.areas.len(),
            climbs: tree.climbs.len(),
            leaf_areas: trails.leaf_areas,
            areas_with_approach: trails.with_approach,
            trail_edges: trails.edges,
            parking_lots: trails.parking_lots,
        },
        attribution,
    };
    let path = opts.out_dir.join("manifest.json");
    let mut json = serde_json::to_string_pretty(&manifest).expect("manifest serializes");
    json.push('\n');
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(io_err(&tmp))?;
    std::fs::rename(&tmp, &path).map_err(io_err(&path))?;
    log(&format!("Wrote {}", opts.out_dir.display()));
    Ok(manifest)
}

fn build_basemap(
    cfg: &AreaConfig,
    basemap: &BasemapConfig,
    opts: &BuildOptions,
    log: &(dyn Fn(&str) + Sync),
) -> Result<FileEntry, BuildError> {
    log(&format!("Tiles: {}", basemap.name));
    let progress = |done: usize, total: usize| {
        if done == total || done.is_multiple_of(500) {
            log(&format!("  fetched {done}/{total}"));
        }
    };
    let report = tiles::fetch_basemap(
        basemap,
        &cfg.bbox,
        &opts.tile_cache,
        &opts.endpoints,
        &opts.fetch,
        &progress,
    )?;
    log(&format!(
        "  {} cached, {} fetched, {} missing upstream, {} failed",
        report.cached,
        report.fetched,
        report.missing,
        report.failed.len()
    ));
    if let Some((z, x, y, why)) = report.failed.first() {
        return Err(BuildError::TilesFailed {
            basemap: basemap.name.clone(),
            count: report.failed.len(),
            first: format!("{z}/{x}/{y}: {why}"),
        });
    }
    // Checked after failures: an outage is retryable, a source that answers
    // "not found" for every tile is not.
    if let Some(empty) = report
        .per_source
        .iter()
        .find(|c| c.available == 0 && c.missing > 0)
    {
        return Err(BuildError::SourceEmpty {
            basemap: basemap.name.clone(),
            source_key: empty.source.clone(),
            missing: empty.missing,
        });
    }
    let name = format!("{}.pmtiles", basemap.name);
    let path = opts.out_dir.join(&name);
    let stats = tiles::write_basemap(basemap, &cfg.name, &cfg.bbox, &opts.tile_cache, &path)?;
    let (sha256, bytes) = sha256_file(&path).map_err(io_err(&path))?;
    Ok(FileEntry {
        path: name,
        kind: "tiles".into(),
        sha256,
        bytes,
        tiles: Some(TileInfo {
            basemap: basemap.name.clone(),
            min_zoom: stats.min_zoom,
            max_zoom: stats.max_zoom,
            tiles: stats.addressed_tiles,
            missing: report.missing as u64,
        }),
    })
}
