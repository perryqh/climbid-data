//! Our `PMTiles` writer checked by an independent reader: the `pmtiles` crate
//! (stadiamaps/pmtiles-rs). If both agree on every tile, the header and the
//! metadata, the archive follows the spec, not just our own reading of it.

use climbid_data_core::pmtiles::{ArchiveInfo, TileType, Writer, tile_id};
use pmtiles::{AsyncPmTilesReader, TileCoord};
use serde_json::json;

fn info() -> ArchiveInfo {
    ArchiveInfo {
        tile_type: TileType::Jpeg,
        bounds: (-89.765, 43.385, -89.655, 43.44),
        metadata: json!({ "name": "compat", "attribution": "USGS" }),
    }
}

/// Tiles for a small pyramid with a deliberately repeated "blank" tile.
fn pyramid() -> Vec<(u8, u32, u32, Vec<u8>)> {
    let mut tiles = Vec::new();
    for z in 13..=16u8 {
        let scale = 1u32 << (z - 13);
        for dx in 0..3 * scale {
            for dy in 0..2 * scale {
                let (x, y) = (2053 * scale + dx, 2996 * scale + dy);
                let body = if (dx + dy) % 5 == 0 {
                    b"blank".to_vec()
                } else {
                    format!("tile {z}/{x}/{y}").into_bytes()
                };
                tiles.push((z, x, y, body));
            }
        }
    }
    tiles
}

fn write(path: &std::path::Path, tiles: &[(u8, u32, u32, Vec<u8>)]) {
    let mut sorted: Vec<_> = tiles
        .iter()
        .map(|(z, x, y, b)| (tile_id(*z, *x, *y), b))
        .collect();
    sorted.sort_by_key(|(id, _)| *id);
    let mut w = Writer::create(path).unwrap();
    for (id, b) in sorted {
        w.add(id, b).unwrap();
    }
    w.finish(&info()).unwrap();
}

#[tokio::test]
async fn an_independent_reader_agrees_on_every_tile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compat.pmtiles");
    let tiles = pyramid();
    write(&path, &tiles);

    let reader = AsyncPmTilesReader::new_with_mmap_path(&path).await.unwrap();
    let header = reader.get_header();
    assert_eq!((header.min_zoom, header.max_zoom), (13, 16));
    assert_eq!(header.tile_type, pmtiles::TileType::Jpeg);
    assert!((header.min_longitude + 89.765).abs() < 1e-6);
    assert!((header.max_latitude - 43.44).abs() < 1e-6);

    for (z, x, y, body) in &tiles {
        let got = reader
            .get_tile(TileCoord::new(*z, *x, *y).unwrap())
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{z}/{x}/{y} missing"));
        assert_eq!(&got[..], &body[..], "{z}/{x}/{y}");
    }
    // A tile outside the pyramid.
    let none = reader
        .get_tile(TileCoord::new(13, 0, 0).unwrap())
        .await
        .unwrap();
    assert!(none.is_none());

    let meta: serde_json::Value =
        serde_json::from_str(&reader.get_metadata().await.unwrap()).unwrap();
    assert_eq!(meta["name"], "compat");
}

#[tokio::test]
async fn an_independent_reader_follows_our_leaf_directories() {
    // Enough distinct tiles at z18 to force leaf directories.
    let mut tiles = Vec::new();
    for x in 0..250u32 {
        for y in 0..200u32 {
            let (x, y) = (67_000 + x, 95_000 + y);
            tiles.push((18u8, x, y, format!("{x},{y}").into_bytes()));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leaves.pmtiles");
    write(&path, &tiles);

    let reader = AsyncPmTilesReader::new_with_mmap_path(&path).await.unwrap();
    for (z, x, y, body) in tiles.iter().step_by(997) {
        let got = reader
            .get_tile(TileCoord::new(*z, *x, *y).unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&got[..], &body[..], "{z}/{x}/{y}");
    }
}
