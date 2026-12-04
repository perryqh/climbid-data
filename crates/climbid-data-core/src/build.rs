//! `climbid-data build`: everything for one area, in one directory.
//!
//! ```text
//! <out>/pack.db           areas, climbs, Mountain Project ids
//! <out>/manifest.json     what's inside, where it came from, checksums
//! ```
//!
//! Builds are reproducible: given the same inputs (snapshot or cached API
//! responses) every output file is byte-identical, so the manifest's
//! checksums are too. Nothing records the wall-clock time.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::AreaConfig;
use crate::openbeta::{self, AreaSource, OpenBetaError};
use crate::packdb::{self, PackDbError};

/// Bump when the pack's layout or table schemas change incompatibly.
///
/// Written to `manifest.json` and to `pack_meta.schema_version` in pack.db.
/// The tables for each version are published in `schema/pack-v<N>.sql`.
/// Version 2 dropped the trail graph, approaches and basemaps of version 1.
/// Version 3 dropped the `climb_fts` search index; `area`, `climb`,
/// `pack_meta` and `mountain_project` are unchanged since version 2.
pub const PACK_SCHEMA_VERSION: u32 = 3;

pub struct BuildOptions {
    pub out_dir: PathBuf,
    /// Describes where `OpenBeta` data came from, for the manifest (e.g. the
    /// snapshot file and its checksum).
    pub openbeta_input: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    OpenBeta(#[from] OpenBetaError),
    #[error(transparent)]
    PackDb(#[from] PackDbError),
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inputs {
    pub openbeta_root: String,
    pub openbeta: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub kind: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub areas: usize,
    pub climbs: usize,
    pub leaf_areas: usize,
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

    let (sha256, bytes) = sha256_file(&db_path).map_err(io_err(&db_path))?;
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
        },
        files: vec![FileEntry {
            path: "pack.db".into(),
            kind: "database".into(),
            sha256,
            bytes,
        }],
        stats: Stats {
            areas: tree.areas.len(),
            climbs: tree.climbs.len(),
            leaf_areas: tree.areas.iter().filter(|a| a.is_leaf).count(),
        },
        attribution: vec!["OpenBeta contributors (CC0)".to_owned()],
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
