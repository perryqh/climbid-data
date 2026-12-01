use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use crag_pack_core::openbeta::{
    self, AreaRow, AreaSource, AreaTree, DiskCache, HttpSource, MemorySource, RetryPolicy,
};
use crag_pack_core::{AreaConfig, packdb};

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
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::CheckConfig { path } => check_config(&path),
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
