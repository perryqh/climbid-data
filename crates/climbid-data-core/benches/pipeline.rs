//! Micro-benchmarks for the hot paths, on the Devils Lake fixtures.
//! Run with `cargo bench -p climbid-data-core`.

use std::hint::black_box;
use std::path::{Path, PathBuf};

use climbid_data_core::AreaConfig;
use climbid_data_core::approach::{self, LeafArea};
use climbid_data_core::dem::Dem;
use climbid_data_core::geo::{decode_polyline, encode_polyline};
use climbid_data_core::openbeta::{MemorySource, walk};
use climbid_data_core::osm;
use climbid_data_core::pmtiles::{self, ArchiveInfo, TileType};
use climbid_data_core::trails::TrailGraph;
use criterion::{Criterion, criterion_group, criterion_main};

fn repo(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn leaf_areas(cfg: &AreaConfig) -> Vec<LeafArea> {
    let mut src = MemorySource::from_snapshot(&repo("fixtures/openbeta/devils_lake.json")).unwrap();
    walk(&mut src, &cfg.openbeta_root, |_| {})
        .unwrap()
        .areas
        .into_iter()
        .filter(|a| a.is_leaf)
        .map(|a| LeafArea {
            uuid: a.uuid,
            name: a.name,
            lat: a.lat.unwrap(),
            lon: a.lng.unwrap(),
        })
        .collect()
}

fn small(c: &mut Criterion) {
    c.bench_function("pmtiles::tile_id z18", |b| {
        b.iter(|| pmtiles::tile_id(black_box(18), black_box(65_722), black_box(95_916)));
    });
    let line: Vec<(f64, f64)> = (0..200)
        .map(|i| (43.4 + f64::from(i) * 1e-4, -89.7 - f64::from(i) * 1e-4))
        .collect();
    let encoded = encode_polyline(&line);
    c.bench_function("polyline encode 200 pts", |b| {
        b.iter(|| encode_polyline(black_box(&line)));
    });
    c.bench_function("polyline decode 200 pts", |b| {
        b.iter(|| decode_polyline(black_box(&encoded)));
    });
    let dem = Dem::load(&repo("fixtures/dem/devils_lake.tif")).unwrap();
    c.bench_function("dem::elevation (bilinear)", |b| {
        b.iter(|| dem.elevation(black_box(43.4175), black_box(-89.7275)));
    });
}

fn pipeline(c: &mut Criterion) {
    let cfg = AreaConfig::load(&repo("areas/devils_lake.toml")).unwrap();
    let dem = Dem::load(&repo("fixtures/dem/devils_lake.tif")).unwrap();
    let osm_path = repo("fixtures/osm/devils_lake.osm.pbf");
    let areas = leaf_areas(&cfg);

    let mut group = c.benchmark_group("devils lake");
    group.sample_size(20);
    group.bench_function("osm::read (bbox, parallel)", |b| {
        b.iter(|| osm::read(&osm_path, Some(&cfg.bbox)).unwrap());
    });
    let extract = osm::read(&osm_path, Some(&cfg.bbox)).unwrap();
    group.bench_function("TrailGraph::build (10 m elevation sampling)", |b| {
        b.iter(|| TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model));
    });
    let graph = TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model);
    group.bench_function("approach::plan (438 areas)", |b| {
        b.iter(|| {
            approach::plan(
                &graph,
                &dem,
                &cfg.approach,
                &cfg.bbox,
                &areas,
                &extract.parkings,
            )
        });
    });
    group.finish();
}

fn pmtiles_write(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap();
    let tiles: Vec<(u64, Vec<u8>)> = (0..5_000u32)
        .map(|i| {
            (
                pmtiles::tile_id(18, 67_000 + i % 100, 95_000 + i / 100),
                vec![u8::try_from(i % 251).unwrap(); 12_000],
            )
        })
        .collect();
    let mut sorted = tiles;
    sorted.sort_by_key(|t| t.0);
    let info = ArchiveInfo {
        tile_type: TileType::Jpeg,
        bounds: (-89.765, 43.385, -89.655, 43.44),
        metadata: serde_json::json!({ "name": "bench" }),
    };
    let mut group = c.benchmark_group("pmtiles");
    group.sample_size(10);
    group.bench_function("write 5,000 x 12 KB tiles", |b| {
        b.iter(|| {
            let mut w = pmtiles::Writer::create(&dir.path().join("b.pmtiles")).unwrap();
            for (id, bytes) in &sorted {
                w.add(*id, bytes).unwrap();
            }
            w.finish(&info).unwrap()
        });
    });
    group.finish();
}

criterion_group!(benches, small, pipeline, pmtiles_write);
criterion_main!(benches);
