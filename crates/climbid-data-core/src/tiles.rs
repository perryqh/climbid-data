//! Raster basemap tiles: which tiles cover an area, fetching them politely
//! into an on-disk cache, and packing a basemap into a `PMTiles` archive.
//!
//! Sources are public-domain US government imagery: the USGS National Map
//! XYZ basemaps (z13-16 around Devils Lake) and NAIP aerial imagery through
//! the `ImageServer` `exportImage` endpoint (for the zooms the XYZ services
//! don't cover). The cache makes rebuilds offline and reproducible, and
//! remembers tiles the server confirmed missing so they aren't re-asked.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::bbox::Bbox;
use crate::pmtiles::{self, ArchiveInfo, ArchiveStats, TileType};

/// Half the Web Mercator world width, meters.
const ORIGIN_SHIFT: f64 = 20_037_508.342_789_244;

/// One upstream tile source covering a zoom range of a basemap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceSpec {
    /// A USGS National Map cached basemap, e.g. `USGSImageryTopo`.
    UsgsXyz {
        service: String,
        min_zoom: u8,
        max_zoom: u8,
    },
    /// NAIP imagery rendered per tile by the USGS NAIP Plus `ImageServer`.
    Naip { min_zoom: u8, max_zoom: u8 },
}

impl SourceSpec {
    #[must_use]
    pub fn zooms(&self) -> (u8, u8) {
        match self {
            SourceSpec::UsgsXyz {
                min_zoom, max_zoom, ..
            }
            | SourceSpec::Naip { min_zoom, max_zoom } => (*min_zoom, *max_zoom),
        }
    }

    /// Directory name in the tile cache.
    #[must_use]
    pub fn cache_key(&self) -> String {
        match self {
            SourceSpec::UsgsXyz { service, .. } => format!("usgs-{service}"),
            SourceSpec::Naip { .. } => "naip".to_owned(),
        }
    }

    #[must_use]
    pub fn attribution(&self) -> &'static str {
        match self {
            SourceSpec::UsgsXyz { .. } => "USGS The National Map",
            SourceSpec::Naip { .. } => "USDA NAIP imagery via USGS The National Map",
        }
    }

    fn url(&self, ep: &Endpoints, z: u8, x: u32, y: u32) -> String {
        match self {
            SourceSpec::UsgsXyz { service, .. } => {
                format!("{}/{service}/MapServer/tile/{z}/{y}/{x}", ep.usgs_basemap)
            }
            SourceSpec::Naip { .. } => {
                let (west, south, east, north) = mercator_bounds(z, x, y);
                format!(
                    "{}?bbox={west},{south},{east},{north}&bboxSR=3857&imageSR=3857\
                     &size=256,256&format=jpg&f=image&interpolation=RSP_BilinearInterpolation",
                    ep.naip_export
                )
            }
        }
    }
}

/// A named basemap (one `PMTiles` archive) built from one or more sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasemapConfig {
    pub name: String,
    #[serde(rename = "source")]
    pub sources: Vec<SourceSpec>,
}

/// Upstream base URLs; tests point these at a local mock server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub usgs_basemap: String,
    pub naip_export: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            usgs_basemap: "https://basemap.nationalmap.gov/arcgis/rest/services".into(),
            naip_export: "https://imagery.nationalmap.gov/arcgis/rest/services/\
                          USGSNAIPPlus/ImageServer/exportImage"
                .into(),
        }
    }
}

/// Highest zoom whose XYZ grid fits in `u32` tile coordinates (and the
/// highest `PMTiles` addresses, see [`crate::pmtiles::tile_id`]).
pub const MAX_GRID_ZOOM: u8 = 31;

/// Tiles along one side of zoom `z`'s grid, as `f64`.
///
/// # Panics
/// Panics if `z > MAX_GRID_ZOOM`.
fn grid_size(z: u8) -> f64 {
    assert!(z <= MAX_GRID_ZOOM, "zoom {z} out of range");
    f64::from(1u32 << z)
}

/// The XYZ tile containing (lat, lon) at zoom `z`.
///
/// # Panics
/// Panics if `z > MAX_GRID_ZOOM`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to the grid
pub fn tile_at(lat: f64, lon: f64, z: u8) -> (u32, u32) {
    let n = grid_size(z);
    let lat = lat.to_radians();
    let x = ((lon + 180.0) / 360.0 * n).floor();
    let y = ((1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / PI) / 2.0 * n).floor();
    let max = n - 1.0;
    (x.clamp(0.0, max) as u32, y.clamp(0.0, max) as u32)
}

/// Every tile at zoom `z` that intersects `bbox`.
///
/// # Panics
/// Panics if `z > MAX_GRID_ZOOM`.
#[must_use]
pub fn tiles_in_bbox(bbox: &Bbox, z: u8) -> Vec<(u32, u32)> {
    let (x0, y1) = tile_at(bbox.south(), bbox.west(), z);
    let (x1, y0) = tile_at(bbox.north(), bbox.east(), z);
    (x0..=x1)
        .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
        .collect()
}

/// Web Mercator bounds of a tile: (minx, miny, maxx, maxy) in meters.
///
/// # Panics
/// Panics if `z > MAX_GRID_ZOOM`.
#[must_use]
pub fn mercator_bounds(z: u8, x: u32, y: u32) -> (f64, f64, f64, f64) {
    let size = 2.0 * ORIGIN_SHIFT / grid_size(z);
    let minx = -ORIGIN_SHIFT + f64::from(x) * size;
    let maxy = ORIGIN_SHIFT - f64::from(y) * size;
    (minx, maxy - size, minx + size, maxy)
}

/// Where fetched tiles live: `<root>/<source>/<z>/<x>/<y>.img`, with an
/// empty `<y>.missing` marker for tiles the server confirmed absent.
#[derive(Debug, Clone)]
pub struct TileCache {
    root: PathBuf,
}

enum Cached {
    Tile(PathBuf),
    Missing,
    Absent,
}

impl TileCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn base(&self, src: &SourceSpec, z: u8, x: u32, y: u32) -> PathBuf {
        self.root
            .join(src.cache_key())
            .join(z.to_string())
            .join(x.to_string())
            .join(y.to_string())
    }

    fn lookup(&self, src: &SourceSpec, z: u8, x: u32, y: u32) -> Cached {
        let base = self.base(src, z, x, y);
        let tile = base.with_extension("img");
        if tile.exists() {
            Cached::Tile(tile)
        } else if base.with_extension("missing").exists() {
            Cached::Missing
        } else {
            Cached::Absent
        }
    }

    fn store(
        &self,
        src: &SourceSpec,
        z: u8,
        x: u32,
        y: u32,
        bytes: Option<&[u8]>,
    ) -> std::io::Result<()> {
        let base = self.base(src, z, x, y);
        fs::create_dir_all(base.parent().expect("cache paths have parents"))?;
        let (path, data) = match bytes {
            Some(b) => (base.with_extension("img"), b),
            None => (base.with_extension("missing"), &[][..]),
        };
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FetchPolicy {
    pub workers: usize,
    /// Minimum gap between request starts across all workers.
    pub min_interval: Duration,
    pub attempts: u32,
    pub base_backoff: Duration,
    pub timeout: Duration,
}

impl Default for FetchPolicy {
    fn default() -> Self {
        // At most 20 requests/second: polite to a free public service.
        Self {
            workers: 8,
            min_interval: Duration::from_millis(50),
            attempts: 3,
            base_backoff: Duration::from_secs(1),
            timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchReport {
    pub cached: usize,
    pub fetched: usize,
    /// Confirmed absent upstream (404, or NAIP's empty-image response).
    pub missing: usize,
    /// (z, x, y, reason) for tiles that could not be fetched.
    pub failed: Vec<(u8, u32, u32, String)>,
    /// Per source (by cache key): tiles available after this run, and tiles
    /// confirmed missing. A source with none available is almost certainly
    /// misconfigured or retired, not a coverage gap.
    pub per_source: Vec<SourceCount>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceCount {
    pub source: String,
    pub available: usize,
    pub missing: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum TilesError {
    #[error("HTTP client: {0}")]
    Client(#[from] reqwest::Error),
    #[error("tile cache: {0}")]
    Cache(#[from] std::io::Error),
    #[error(transparent)]
    PmTiles(#[from] pmtiles::PmTilesError),
    #[error("basemap {basemap}: tile {z}/{x}/{y} is not a JPEG or PNG image")]
    NotAnImage {
        basemap: String,
        z: u8,
        x: u32,
        y: u32,
    },
    #[error("basemap {basemap}: mixes {first:?} and {other:?} tiles")]
    MixedTypes {
        basemap: String,
        first: TileType,
        other: TileType,
    },
    #[error("basemap {0} has no tiles in the cache")]
    Empty(String),
}

enum Outcome {
    Tile(Vec<u8>),
    Missing,
    Retry(String),
    Fail(String),
}

fn image_type(bytes: &[u8]) -> Option<TileType> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some(TileType::Jpeg),
        [0x89, b'P', b'N', b'G', ..] => Some(TileType::Png),
        _ => None,
    }
}

fn fetch_once(client: &Client, src: &SourceSpec, url: &str) -> Outcome {
    let resp = match client.get(url).send() {
        Ok(r) => r,
        Err(e) => return Outcome::Retry(e.to_string()),
    };
    let status = resp.status();
    if status == StatusCode::NOT_FOUND {
        return Outcome::Missing;
    }
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return Outcome::Retry(format!("HTTP {status}"));
    }
    if !status.is_success() {
        return Outcome::Fail(format!("HTTP {status}"));
    }
    let bytes = match resp.bytes() {
        Ok(b) => b.to_vec(),
        Err(e) => return Outcome::Retry(e.to_string()),
    };
    // NAIP answers outside its coverage with a tiny blank image.
    if matches!(src, SourceSpec::Naip { .. }) && bytes.len() < 500 {
        return Outcome::Missing;
    }
    if image_type(&bytes).is_none() {
        // ArcGIS reports errors as JSON with HTTP 200.
        let snippet: String = String::from_utf8_lossy(&bytes).chars().take(120).collect();
        return Outcome::Fail(format!("not an image: {snippet}"));
    }
    Outcome::Tile(bytes)
}

/// Makes sure every tile of `basemap` inside `bbox` is in the cache,
/// fetching what's absent. Already-cached tiles cost nothing.
///
/// # Errors
/// Returns an error if the HTTP client cannot be built or the cache cannot
/// be written. Individual tile failures are reported, not raised.
///
/// # Panics
/// Panics if a download worker panicked (a poisoned lock).
pub fn fetch_basemap(
    basemap: &BasemapConfig,
    bbox: &Bbox,
    cache: &TileCache,
    endpoints: &Endpoints,
    policy: &FetchPolicy,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<FetchReport, TilesError> {
    let mut report = FetchReport::default();
    let mut todo = VecDeque::new();
    for (si, src) in basemap.sources.iter().enumerate() {
        report.per_source.push(SourceCount {
            source: src.cache_key(),
            ..SourceCount::default()
        });
        let (lo, hi) = src.zooms();
        for z in lo..=hi {
            for (x, y) in tiles_in_bbox(bbox, z) {
                match cache.lookup(src, z, x, y) {
                    Cached::Tile(_) => {
                        report.cached += 1;
                        report.per_source[si].available += 1;
                    }
                    Cached::Missing => {
                        report.missing += 1;
                        report.per_source[si].missing += 1;
                    }
                    Cached::Absent => todo.push_back((si, src, z, x, y)),
                }
            }
        }
    }
    let total = todo.len();
    if total == 0 {
        return Ok(report);
    }
    let client = Client::builder()
        .user_agent(concat!("climbid-data/", env!("CARGO_PKG_VERSION")))
        .timeout(policy.timeout)
        .build()?;
    let queue = Mutex::new(todo);
    let next_slot = Mutex::new(Instant::now());
    let shared = Mutex::new((report, 0usize, None::<std::io::Error>));

    thread::scope(|scope| {
        for _ in 0..policy.workers.max(1) {
            scope.spawn(|| {
                loop {
                    let Some((si, src, z, x, y)) = queue.lock().unwrap().pop_front() else {
                        return;
                    };
                    let url = src.url(endpoints, z, x, y);
                    let mut last = String::new();
                    let mut outcome = None;
                    for attempt in 0..policy.attempts.max(1) {
                        if attempt > 0 {
                            thread::sleep(policy.base_backoff * 2u32.pow(attempt - 1));
                        }
                        // Global rate limit: claim the next start slot.
                        let wait = {
                            let mut slot = next_slot.lock().unwrap();
                            let now = Instant::now();
                            let start = (*slot).max(now);
                            *slot = start + policy.min_interval;
                            start - now
                        };
                        thread::sleep(wait);
                        match fetch_once(&client, src, &url) {
                            Outcome::Retry(why) => last = why,
                            done => {
                                outcome = Some(done);
                                break;
                            }
                        }
                    }
                    let stored = match &outcome {
                        Some(Outcome::Tile(bytes)) => cache.store(src, z, x, y, Some(bytes)),
                        Some(Outcome::Missing) => cache.store(src, z, x, y, None),
                        _ => Ok(()),
                    };
                    let mut s = shared.lock().unwrap();
                    match outcome {
                        Some(Outcome::Tile(_)) => {
                            s.0.fetched += 1;
                            s.0.per_source[si].available += 1;
                        }
                        Some(Outcome::Missing) => {
                            s.0.missing += 1;
                            s.0.per_source[si].missing += 1;
                        }
                        Some(Outcome::Fail(why)) => s.0.failed.push((z, x, y, why)),
                        Some(Outcome::Retry(_)) | None => s.0.failed.push((z, x, y, last)),
                    }
                    if let Err(e) = stored {
                        s.2.get_or_insert(e);
                    }
                    s.1 += 1;
                    progress(s.1, total);
                }
            });
        }
    });

    let (mut report, _, io_error) = shared.into_inner().unwrap();
    if let Some(e) = io_error {
        return Err(e.into());
    }
    report.failed.sort();
    Ok(report)
}

/// Packs a basemap's cached tiles into a `PMTiles` archive at `out`. Where
/// two sources overlap at a zoom, the first listed wins.
///
/// # Errors
/// Returns an error if a cached tile is unreadable or not an image, tile
/// types are mixed, there are no tiles, or writing fails.
///
/// # Panics
/// Never: an empty tile list returns [`TilesError::Empty`] first.
pub fn write_basemap(
    basemap: &BasemapConfig,
    area_name: &str,
    bbox: &Bbox,
    cache: &TileCache,
    out: &Path,
) -> Result<ArchiveStats, TilesError> {
    let mut tiles: Vec<(u64, PathBuf, u8, u32, u32)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for src in &basemap.sources {
        let (lo, hi) = src.zooms();
        for z in lo..=hi {
            for (x, y) in tiles_in_bbox(bbox, z) {
                let id = pmtiles::tile_id(z, x, y);
                if !seen.insert(id) {
                    continue;
                }
                if let Cached::Tile(path) = cache.lookup(src, z, x, y) {
                    tiles.push((id, path, z, x, y));
                }
            }
        }
    }
    if tiles.is_empty() {
        return Err(TilesError::Empty(basemap.name.clone()));
    }
    tiles.sort_by_key(|t| t.0);

    let mut writer = pmtiles::Writer::create(out)?;
    let mut kind: Option<TileType> = None;
    for (id, path, z, x, y) in &tiles {
        let bytes = fs::read(path)?;
        let this = image_type(&bytes).ok_or_else(|| TilesError::NotAnImage {
            basemap: basemap.name.clone(),
            z: *z,
            x: *x,
            y: *y,
        })?;
        match kind {
            None => kind = Some(this),
            Some(first) if first != this => {
                return Err(TilesError::MixedTypes {
                    basemap: basemap.name.clone(),
                    first,
                    other: this,
                });
            }
            Some(_) => {}
        }
        writer.add(*id, &bytes)?;
    }
    let mut attribution: Vec<&str> = basemap
        .sources
        .iter()
        .map(SourceSpec::attribution)
        .collect();
    attribution.dedup();
    let tile_type = kind.expect("at least one tile");
    let info = ArchiveInfo {
        tile_type,
        bounds: (bbox.west(), bbox.south(), bbox.east(), bbox.north()),
        // serde_json's default map is ordered, so this serializes the same
        // way every time.
        metadata: json!({
            "name": format!("{area_name} {}", basemap.name),
            "type": "baselayer",
            "format": if tile_type == TileType::Png { "png" } else { "jpg" },
            "attribution": attribution.join("; "),
            "description": "Public-domain US government imagery, packed by climbid-data",
        }),
    };
    Ok(writer.finish(&info)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    fn bbox() -> Bbox {
        Bbox::new(43.385, -89.765, 43.440, -89.655).unwrap()
    }

    fn naip_big() -> Vec<u8> {
        let mut v = JPEG.to_vec();
        v.resize(600, 7);
        v
    }

    fn fast() -> FetchPolicy {
        FetchPolicy {
            workers: 4,
            min_interval: Duration::ZERO,
            attempts: 3,
            base_backoff: Duration::from_millis(1),
            timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn tile_math_matches_known_values() {
        // Devils Lake at z13 (matches climbid's Python tool).
        assert_eq!(tile_at(43.44, -89.765, 13), (2053, 2996));
        // The deepest grid u32 holds: no shift overflow, corners clamp onto it.
        let last = (1u32 << MAX_GRID_ZOOM) - 1;
        assert_eq!(tile_at(89.0, 179.999_999_9, MAX_GRID_ZOOM), (last, 0));
        assert_eq!(tile_at(-89.0, -180.0, MAX_GRID_ZOOM), (0, last));
        assert_eq!(tile_at(43.385, -89.655, 13), (2055, 2998));
        // Same tile counts as climbid's tools/build_mbtiles.py.
        assert_eq!(tiles_in_bbox(&bbox(), 13).len(), 9);
        assert_eq!(tiles_in_bbox(&bbox(), 16).len(), 315);
        assert_eq!(tiles_in_bbox(&bbox(), 18).len(), 4617);
    }

    #[test]
    fn mercator_bounds_tile_the_world() {
        assert_eq!(
            mercator_bounds(0, 0, 0),
            (-ORIGIN_SHIFT, -ORIGIN_SHIFT, ORIGIN_SHIFT, ORIGIN_SHIFT)
        );
        let (west, _, east, north) = mercator_bounds(1, 1, 0);
        assert_eq!((west, east, north), (0.0, ORIGIN_SHIFT, ORIGIN_SHIFT));
    }

    #[test]
    fn mercator_bounds_at_the_deepest_grid() {
        let last = (1u32 << MAX_GRID_ZOOM) - 1;
        let (_, south, east, _) = mercator_bounds(MAX_GRID_ZOOM, last, last);
        assert!((east - ORIGIN_SHIFT).abs() < 1e-6, "{east}");
        assert!((south + ORIGIN_SHIFT).abs() < 1e-6, "{south}");
    }

    #[test]
    #[should_panic(expected = "zoom 32 out of range")]
    fn tile_at_refuses_zooms_past_the_grid() {
        let _ = tile_at(43.4, -89.7, 32);
    }

    #[test]
    #[should_panic(expected = "zoom 255 out of range")]
    fn mercator_bounds_refuses_zooms_past_the_grid() {
        let _ = mercator_bounds(255, 0, 0);
    }

    #[test]
    fn urls_follow_each_service() {
        let ep = Endpoints::default();
        let usgs = SourceSpec::UsgsXyz {
            service: "USGSTopo".into(),
            min_zoom: 13,
            max_zoom: 16,
        };
        assert_eq!(
            usgs.url(&ep, 13, 2053, 2996),
            "https://basemap.nationalmap.gov/arcgis/rest/services/USGSTopo/MapServer/tile/13/2996/2053"
        );
        let naip = SourceSpec::Naip {
            min_zoom: 17,
            max_zoom: 18,
        }
        .url(&ep, 17, 1, 2);
        assert!(
            naip.contains("USGSNAIPPlus/ImageServer/exportImage?bbox="),
            "{naip}"
        );
        assert!(
            naip.contains("bboxSR=3857") && naip.contains("size=256,256"),
            "{naip}"
        );
    }

    fn one_zoom() -> BasemapConfig {
        BasemapConfig {
            name: "topo".into(),
            sources: vec![SourceSpec::UsgsXyz {
                service: "USGSTopo".into(),
                min_zoom: 13,
                max_zoom: 13,
            }],
        }
    }

    fn endpoints(server: &mockito::Server) -> Endpoints {
        Endpoints {
            usgs_basemap: server.url(),
            naip_export: format!("{}/naip", server.url()),
        }
    }

    #[test]
    fn fetches_into_the_cache_then_reuses_it() {
        let mut server = mockito::Server::new();
        let m = server
            .mock(
                "GET",
                mockito::Matcher::Regex("^/USGSTopo/MapServer/tile/13/".into()),
            )
            .with_body(JPEG)
            .expect(9)
            .create();
        let dir = tempfile::tempdir().unwrap();
        let cache = TileCache::new(dir.path());
        let r1 = fetch_basemap(
            &one_zoom(),
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((r1.fetched, r1.cached, r1.missing), (9, 0, 0));
        let r2 = fetch_basemap(
            &one_zoom(),
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((r2.fetched, r2.cached), (0, 9));
        m.assert();
    }

    #[test]
    fn missing_tiles_are_remembered_and_errors_are_not() {
        let mut server = mockito::Server::new();
        // Column 2053 is absent; column 2054 keeps failing; 2055 works.
        server
            .mock("GET", mockito::Matcher::Regex("/13/\\d+/2053$".into()))
            .with_status(404)
            .expect(3)
            .create();
        let broken = server
            .mock("GET", mockito::Matcher::Regex("/13/\\d+/2054$".into()))
            .with_status(503)
            .expect(9) // 3 tiles x 3 attempts
            .create();
        server
            .mock("GET", mockito::Matcher::Regex("/13/\\d+/2055$".into()))
            .with_body(JPEG)
            .create();
        let dir = tempfile::tempdir().unwrap();
        let cache = TileCache::new(dir.path());
        let r = fetch_basemap(
            &one_zoom(),
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((r.fetched, r.missing, r.failed.len()), (3, 3, 3));
        assert!(r.failed[0].3.contains("503"), "{:?}", r.failed);
        assert_eq!(
            r.per_source,
            [SourceCount {
                source: "usgs-USGSTopo".into(),
                available: 3,
                missing: 3
            }]
        );
        broken.assert();
        // Rerun: missing tiles stay cached as missing; failures are retried.
        let r2 = fetch_basemap(
            &one_zoom(),
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((r2.cached, r2.missing, r2.failed.len()), (3, 3, 3));
    }

    #[test]
    fn json_error_bodies_are_failures_not_tiles() {
        let mut server = mockito::Server::new();
        server
            .mock("GET", mockito::Matcher::Any)
            .with_body(r#"{"error":{"code":500,"message":"Invalid query"}}"#)
            .create();
        let dir = tempfile::tempdir().unwrap();
        let cache = TileCache::new(dir.path());
        let r = fetch_basemap(
            &one_zoom(),
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(r.failed.len(), 9);
        assert!(r.failed[0].3.contains("not an image"), "{:?}", r.failed[0]);
    }

    #[test]
    fn naip_blank_responses_count_as_missing() {
        let mut server = mockito::Server::new();
        server
            .mock("GET", mockito::Matcher::Regex("^/naip\\?".into()))
            .with_body(JPEG) // under 500 bytes: NAIP's "nothing here"
            .create();
        let naip = BasemapConfig {
            name: "imagery".into(),
            sources: vec![SourceSpec::Naip {
                min_zoom: 13,
                max_zoom: 13,
            }],
        };
        let dir = tempfile::tempdir().unwrap();
        let r = fetch_basemap(
            &naip,
            &bbox(),
            &TileCache::new(dir.path()),
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((r.fetched, r.missing), (0, 9));
    }

    #[test]
    fn rate_limit_spaces_out_requests() {
        let mut server = mockito::Server::new();
        server
            .mock("GET", mockito::Matcher::Any)
            .with_body(JPEG)
            .create();
        let policy = FetchPolicy {
            min_interval: Duration::from_millis(20),
            ..fast()
        };
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        fetch_basemap(
            &one_zoom(),
            &bbox(),
            &TileCache::new(dir.path()),
            &endpoints(&server),
            &policy,
            &|_, _| {},
        )
        .unwrap();
        // 9 requests, 8 gaps of 20 ms, even with 4 workers.
        assert!(
            start.elapsed() >= Duration::from_millis(160),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn writes_a_basemap_with_two_sources() {
        let mut server = mockito::Server::new();
        server
            .mock("GET", mockito::Matcher::Regex("^/USGS".into()))
            .with_body(JPEG)
            .create();
        server
            .mock("GET", mockito::Matcher::Regex("^/naip".into()))
            .with_body(naip_big())
            .create();
        let imagery = BasemapConfig {
            name: "imagery".into(),
            sources: vec![
                SourceSpec::UsgsXyz {
                    service: "USGSImageryTopo".into(),
                    min_zoom: 13,
                    max_zoom: 13,
                },
                SourceSpec::Naip {
                    min_zoom: 14,
                    max_zoom: 14,
                },
            ],
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = TileCache::new(dir.path().join("cache"));
        let r = fetch_basemap(
            &imagery,
            &bbox(),
            &cache,
            &endpoints(&server),
            &fast(),
            &|_, _| {},
        )
        .unwrap();
        assert!(r.failed.is_empty(), "{r:?}");
        let out = dir.path().join("imagery.pmtiles");
        let stats = write_basemap(&imagery, "Devils Lake", &bbox(), &cache, &out).unwrap();
        assert_eq!((stats.min_zoom, stats.max_zoom), (13, 14));
        assert_eq!(stats.tile_contents, 2, "one tile body per source");

        let mut reader = pmtiles::Reader::open(&out).unwrap();
        assert_eq!(reader.get(13, 2053, 2996).unwrap().as_deref(), Some(JPEG));
        let (x, y) = tile_at(43.41, -89.7, 14);
        assert_eq!(reader.get(14, x, y).unwrap(), Some(naip_big()));
        assert_eq!(reader.header.metadata["name"], "Devils Lake imagery");
        assert_eq!(
            reader.header.metadata["attribution"],
            "USGS The National Map; USDA NAIP imagery via USGS The National Map"
        );
    }

    #[test]
    fn writing_rejects_non_images_in_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = TileCache::new(dir.path());
        let src = &one_zoom().sources[0];
        cache.store(src, 13, 2053, 2996, Some(b"<html>")).unwrap();
        let err = write_basemap(
            &one_zoom(),
            "x",
            &bbox(),
            &cache,
            &dir.path().join("o.pmtiles"),
        )
        .unwrap_err();
        assert!(matches!(err, TilesError::NotAnImage { .. }), "{err}");
    }

    #[test]
    fn writing_an_empty_cache_fails() {
        let dir = tempfile::tempdir().unwrap();
        let err = write_basemap(
            &one_zoom(),
            "x",
            &bbox(),
            &TileCache::new(dir.path()),
            &dir.path().join("o.pmtiles"),
        )
        .unwrap_err();
        assert!(matches!(err, TilesError::Empty(_)));
    }
}
