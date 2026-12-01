use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use crag_pack_core::AreaConfig;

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
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::CheckConfig { path } => {
            let cfg = AreaConfig::load(&path)?;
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
        }
    }
    Ok(())
}
