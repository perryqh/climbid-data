use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use climbid_data_core::build::{self, BuildOptions};
use climbid_data_core::openbeta::{
    self, AreaRow, AreaSource, AreaTree, DiskCache, HttpSource, MemorySource, RetryPolicy,
};
use climbid_data_core::{AreaConfig, diff, packdb};

/// Build climbing packs (areas and climbs in `pack.db`)
/// from `OpenBeta`.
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
        /// Read areas from a snapshot file (see `climbid-data snapshot`)
        /// instead of the API or cache.
        #[arg(long, conflicts_with = "offline")]
        snapshot: Option<PathBuf>,
    },
    /// Fetch the area's whole `OpenBeta` tree from the API (no cache) and
    /// write it as a snapshot file, the offline input for `--snapshot` and the
    /// test fixtures.
    Snapshot {
        /// Path to an area TOML file.
        config: PathBuf,
        /// Snapshot file to write (replaced if it exists).
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Build a complete pack in one directory: `pack.db` (areas, climbs) and
    /// `manifest.json`. Rebuilds reuse cached API responses.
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
        /// Cache root for API responses (under `openbeta/`).
        #[arg(long, default_value = ".climbid-data-cache")]
        cache_dir: PathBuf,
    },
    /// Compare two `pack.db` files: climbs and areas removed, added, renamed,
    /// moved or regraded. Run it before replacing a pack, since anything that
    /// refers to a removed climb's id is left pointing at nothing.
    Diff {
        /// The pack in use now.
        old: PathBuf,
        /// The pack that would replace it.
        new: PathBuf,
        /// Print JSON instead of Markdown.
        #[arg(long)]
        json: bool,
        /// Exit with status 2 if any climb or area id was removed.
        #[arg(long)]
        fail_on_removed: bool,
    },
}

/// Exit status of `diff --fail-on-removed` when ids were removed, so scripts
/// can tell it apart from an error (status 1).
const EXIT_IDS_REMOVED: u8 = 2;

fn main() -> Result<ExitCode> {
    match Cli::parse().command {
        Command::Diff {
            old,
            new,
            json,
            fail_on_removed,
        } => diff_packs(&old, &new, json, fail_on_removed),
        other => run(other).map(|()| ExitCode::SUCCESS),
    }
}

fn diff_packs(old: &Path, new: &Path, json: bool, fail_on_removed: bool) -> Result<ExitCode> {
    let d = diff::diff_files(old, new)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&d)?);
    } else {
        print!("{}", d.to_markdown());
    }
    if fail_on_removed && d.removes_ids() {
        eprintln!(
            "{} climbs and {} areas in {} are not in {}",
            d.removed_climbs.len(),
            d.removed_areas.len(),
            old.display(),
            new.display()
        );
        return Ok(ExitCode::from(EXIT_IDS_REMOVED));
    }
    Ok(ExitCode::SUCCESS)
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Diff { .. } => unreachable!("main runs diff itself"),
        Command::CheckConfig { path } => check_config(&path),
        Command::Snapshot { config, out } => write_snapshot(&config, &out),
        Command::Build {
            config,
            out_dir,
            snapshot,
            offline,
            cache_dir,
        } => build_pack(&config, out_dir, snapshot.as_deref(), offline, &cache_dir),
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

fn write_snapshot(config: &Path, out: &Path) -> Result<()> {
    let cfg = AreaConfig::load(config)?;
    let mut http = HttpSource::new(RetryPolicy::default())?.on_retry(|uuid, why, wait| {
        eprintln!("  retrying {uuid} after {why}; waiting {wait:?}");
    });
    let fetched_at = openbeta::utc_timestamp(std::time::SystemTime::now());
    let doc = openbeta::snapshot(&mut http, &cfg.openbeta_root, &fetched_at, |n, name| {
        eprintln!("{n:4}  {name}");
    })
    .with_context(|| format!("snapshotting OpenBeta tree from {}", cfg.openbeta_root))?;
    openbeta::write_snapshot(out, &doc)?;
    let areas = doc["areas"].as_object().map_or(0, serde_json::Map::len);
    println!("wrote {areas} areas to {}", out.display());
    Ok(())
}

fn report_cache<S: AreaSource>(cache: &DiskCache<S>) {
    let (hits, misses) = cache.stats();
    eprintln!("cache: {hits} hits, {misses} fetched");
}

fn build_pack(
    config: &Path,
    out_dir: PathBuf,
    snapshot: Option<&Path>,
    offline: bool,
    cache_dir: &Path,
) -> Result<()> {
    let cfg = AreaConfig::load(config)?;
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
        openbeta_input,
    };
    let manifest = build::build(&cfg, source.as_mut(), &opts, &|line| eprintln!("{line}"))?;
    let s = &manifest.stats;
    println!(
        "{}: {} areas ({} with climbs), {} climbs, {} files",
        manifest.pack_id,
        s.areas,
        s.leaf_areas,
        s.climbs,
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
    Ok(())
}
