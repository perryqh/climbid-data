//! Core library for `climbid-data`: builds climbing packs (areas, climbs and
//! a search index in `pack.db`) from `OpenBeta`. The `climbid-data` CLI is a
//! thin wrapper around this crate.

pub mod bbox;
pub mod build;
pub mod config;
pub mod openbeta;
pub mod packdb;

pub use bbox::Bbox;
pub use config::AreaConfig;
