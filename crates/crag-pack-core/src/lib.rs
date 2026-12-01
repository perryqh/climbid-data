//! Core library for `crag-pack`: builds offline climbing packs from
//! `OpenBeta`, OpenStreetMap and USGS data. The `crag-pack` CLI is a thin
//! wrapper around this crate.

pub mod approach;
pub mod bbox;
pub mod build;
pub mod config;
pub mod dem;
pub mod geo;
pub mod openbeta;
pub mod osm;
pub mod packdb;
pub mod pmtiles;
pub mod tiles;
pub mod trails;
pub mod walking;
pub mod web;

pub use bbox::Bbox;
pub use config::AreaConfig;
