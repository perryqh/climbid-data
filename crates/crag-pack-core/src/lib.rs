//! Core library for `crag-pack`: builds offline climbing packs from
//! `OpenBeta`, OpenStreetMap and USGS data. The `crag-pack` CLI is a thin
//! wrapper around this crate.

pub mod bbox;
pub mod config;

pub use bbox::Bbox;
pub use config::AreaConfig;
