//! A small `PMTiles` v3 writer and reader for raster tile archives.
//!
//! `PMTiles` is a single-file tile archive designed for HTTP range requests:
//! a fixed 127-byte header, a root directory (within the first 16 KiB),
//! JSON metadata, optional leaf directories, then tile data. Tiles are
//! addressed by a Hilbert-curve tile id. Directories are varint-encoded
//! columns, gzip-compressed. Spec:
//! <https://github.com/protomaps/PMTiles/blob/main/spec/v3/spec.md>
//!
//! The writer streams tile data to a temporary file (memory stays
//! proportional to the directory, not the tiles), deduplicates identical
//! tiles by SHA-256, and run-length encodes repeats. Output is
//! deterministic: same tiles and metadata, same bytes.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::Compression as GzLevel;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

const HEADER_LEN: usize = 127;
/// The header plus root directory must fit in the first 16 KiB, so a
/// client can fetch both in one request.
const ROOT_BUDGET: usize = 16_384 - HEADER_LEN;

const COMPRESSION_NONE: u8 = 1;
const COMPRESSION_GZIP: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileType {
    Png = 2,
    Jpeg = 3,
    Webp = 4,
}

#[derive(Debug, thiserror::Error)]
pub enum PmTilesError {
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("tile ids must be added in increasing order ({prev} then {next})")]
    OutOfOrder { prev: u64, next: u64 },
    #[error("not a PMTiles v3 archive: {0}")]
    Format(String),
}

/// The Hilbert tile id of (z, x, y): every tile at lower zooms first, then
/// the position along the Hilbert curve at zoom `z`.
///
/// # Panics
/// Panics if `z > MAX_GRID_ZOOM` (31), or `x` or `y` is outside zoom `z`'s grid.
#[must_use]
#[allow(clippy::many_single_char_names)] // the spec's own notation
pub fn tile_id(z: u8, x: u32, y: u32) -> u64 {
    assert!(z <= crate::tiles::MAX_GRID_ZOOM, "zoom {z} out of range");
    let n = 1u64 << z;
    assert!(
        u64::from(x) < n && u64::from(y) < n,
        "tile {z}/{x}/{y} out of range"
    );
    // Tiles at all lower zooms: (4^z - 1) / 3.
    let base = ((1u64 << (2 * u32::from(z))) - 1) / 3;
    let (mut x, mut y) = (u64::from(x), u64::from(y));
    let mut d = 0u64;
    let mut s = n / 2;
    while s > 0 {
        let rx = u64::from(x & s > 0);
        let ry = u64::from(y & s > 0);
        d += s * s * ((3 * rx) ^ ry);
        // Rotate the quadrant so the curve stays continuous.
        if ry == 0 {
            if rx == 1 {
                x = n - 1 - x;
                y = n - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    base + d
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    tile_id: u64,
    offset: u64,
    length: u32,
    run_length: u32,
}

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(u8::try_from(v & 0x7f).unwrap() | 0x80);
        v >>= 7;
    }
    out.push(u8::try_from(v).unwrap());
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64, PmTilesError> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf
            .get(*pos)
            .ok_or_else(|| PmTilesError::Format("truncated varint".into()))?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Ok(v);
        }
    }
    Err(PmTilesError::Format("varint too long".into()))
}

fn gzip(data: &[u8]) -> Vec<u8> {
    // flate2 writes mtime 0 and no file name, so output is deterministic.
    let mut enc = GzEncoder::new(Vec::new(), GzLevel::best());
    enc.write_all(data).expect("writing to a Vec cannot fail");
    enc.finish().expect("writing to a Vec cannot fail")
}

fn gunzip(data: &[u8]) -> Result<Vec<u8>, PmTilesError> {
    let mut out = Vec::new();
    GzDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| PmTilesError::Format(format!("bad gzip: {e}")))?;
    Ok(out)
}

/// Columnar varint encoding from the spec, then gzip.
fn encode_directory(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    push_varint(&mut out, entries.len() as u64);
    let mut last = 0;
    for e in entries {
        push_varint(&mut out, e.tile_id - last);
        last = e.tile_id;
    }
    for e in entries {
        push_varint(&mut out, u64::from(e.run_length));
    }
    for e in entries {
        push_varint(&mut out, u64::from(e.length));
    }
    for (i, e) in entries.iter().enumerate() {
        // 0 means "directly after the previous entry's data".
        if i > 0 && e.offset == entries[i - 1].offset + u64::from(entries[i - 1].length) {
            push_varint(&mut out, 0);
        } else {
            push_varint(&mut out, e.offset + 1);
        }
    }
    gzip(&out)
}

fn decode_directory(compressed: &[u8]) -> Result<Vec<Entry>, PmTilesError> {
    let buf = gunzip(compressed)?;
    let mut pos = 0;
    let n = usize::try_from(read_varint(&buf, &mut pos)?)
        .map_err(|_| PmTilesError::Format("directory too large".into()))?;
    let mut entries = vec![
        Entry {
            tile_id: 0,
            offset: 0,
            length: 0,
            run_length: 0
        };
        n
    ];
    let mut last = 0;
    for e in &mut entries {
        last += read_varint(&buf, &mut pos)?;
        e.tile_id = last;
    }
    let small =
        |v: u64| u32::try_from(v).map_err(|_| PmTilesError::Format("field overflow".into()));
    for e in &mut entries {
        e.run_length = small(read_varint(&buf, &mut pos)?)?;
    }
    for e in &mut entries {
        e.length = small(read_varint(&buf, &mut pos)?)?;
    }
    for i in 0..n {
        let v = read_varint(&buf, &mut pos)?;
        entries[i].offset = if v == 0 && i > 0 {
            entries[i - 1].offset + u64::from(entries[i - 1].length)
        } else {
            v.checked_sub(1)
                .ok_or_else(|| PmTilesError::Format("bad first offset".into()))?
        };
    }
    Ok(entries)
}

/// Archive-wide properties written to the header and metadata.
#[derive(Debug, Clone)]
pub struct ArchiveInfo {
    pub tile_type: TileType,
    /// (west, south, east, north) in degrees.
    pub bounds: (f64, f64, f64, f64),
    /// JSON metadata (name, attribution, ...). Serialized as given; use an
    /// ordered structure for deterministic output.
    pub metadata: serde_json::Value,
}

/// Streams tiles into a new archive. Add tiles in increasing tile-id order,
/// then call [`finish`](Self::finish).
pub struct Writer {
    path: PathBuf,
    data_path: PathBuf,
    data: BufWriter<File>,
    data_len: u64,
    entries: Vec<Entry>,
    contents: HashMap<[u8; 32], (u64, u32)>,
    addressed: u64,
    min_zoom: u8,
    max_zoom: u8,
}

fn zoom_of(id: u64) -> u8 {
    // Smallest z whose cumulative tile count exceeds id.
    let mut z = 0u8;
    while ((1u64 << (2 * (u32::from(z) + 1))) - 1) / 3 <= id {
        z += 1;
    }
    z
}

impl Writer {
    /// Starts an archive at `path`. Tile data is staged next to it.
    ///
    /// # Errors
    /// Returns an error if the staging file cannot be created.
    pub fn create(path: &Path) -> Result<Self, PmTilesError> {
        let data_path = path.with_extension("pmtiles.data.tmp");
        let file = File::create(&data_path).map_err(|e| io_err(&data_path, e))?;
        Ok(Self {
            path: path.to_owned(),
            data_path,
            data: BufWriter::new(file),
            data_len: 0,
            entries: Vec::new(),
            contents: HashMap::new(),
            addressed: 0,
            min_zoom: u8::MAX,
            max_zoom: 0,
        })
    }

    /// Adds one tile.
    ///
    /// # Errors
    /// Returns an error if ids are not increasing or staging fails.
    ///
    /// # Panics
    /// Panics if a single tile exceeds 4 GiB.
    pub fn add(&mut self, id: u64, bytes: &[u8]) -> Result<(), PmTilesError> {
        if let Some(last) = self.entries.last() {
            let last_id = last.tile_id + u64::from(last.run_length) - 1;
            if id <= last_id {
                return Err(PmTilesError::OutOfOrder {
                    prev: last_id,
                    next: id,
                });
            }
        }
        let hash: [u8; 32] = Sha256::digest(bytes).into();
        let (offset, length) = if let Some(&seen) = self.contents.get(&hash) {
            seen
        } else {
            let at = (
                self.data_len,
                u32::try_from(bytes.len()).expect("tile under 4 GiB"),
            );
            self.data
                .write_all(bytes)
                .map_err(|e| io_err(&self.data_path, e))?;
            self.data_len += bytes.len() as u64;
            self.contents.insert(hash, at);
            at
        };
        self.addressed += 1;
        let z = zoom_of(id);
        self.min_zoom = self.min_zoom.min(z);
        self.max_zoom = self.max_zoom.max(z);
        // Extend a run when this tile directly follows one with the same data.
        if let Some(last) = self.entries.last_mut()
            && last.offset == offset
            && last.length == length
            && last.tile_id + u64::from(last.run_length) == id
        {
            last.run_length += 1;
            return Ok(());
        }
        self.entries.push(Entry {
            tile_id: id,
            offset,
            length,
            run_length: 1,
        });
        Ok(())
    }

    /// Writes the archive and removes the staging file.
    ///
    /// # Errors
    /// Returns an error if writing fails or the archive is empty.
    pub fn finish(mut self, info: &ArchiveInfo) -> Result<ArchiveStats, PmTilesError> {
        if self.entries.is_empty() {
            return Err(PmTilesError::Format("no tiles to write".into()));
        }
        self.data.flush().map_err(|e| io_err(&self.data_path, e))?;
        let (root, leaves) = build_directories(&self.entries);
        let metadata = gzip(info.metadata.to_string().as_bytes());

        let root_offset = HEADER_LEN as u64;
        let metadata_offset = root_offset + root.len() as u64;
        let leaf_offset = metadata_offset + metadata.len() as u64;
        let data_offset = leaf_offset + leaves.len() as u64;

        let (west, south, east, north) = info.bounds;
        let e7 = |deg: f64| -> i32 {
            #[allow(clippy::cast_possible_truncation)] // |deg| <= 180
            let v = (deg * 1e7).round() as i32;
            v
        };
        let mut h = Vec::with_capacity(HEADER_LEN);
        h.extend_from_slice(b"PMTiles");
        h.push(3);
        for v in [
            root_offset,
            root.len() as u64,
            metadata_offset,
            metadata.len() as u64,
            leaf_offset,
            leaves.len() as u64,
            data_offset,
            self.data_len,
            self.addressed,
            self.entries.len() as u64,
            self.contents.len() as u64,
        ] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        h.extend_from_slice(&[
            1, // clustered: data is in tile-id order
            COMPRESSION_GZIP,
            COMPRESSION_NONE, // raster tiles are already compressed images
            info.tile_type as u8,
            self.min_zoom,
            self.max_zoom,
        ]);
        for v in [e7(west), e7(south), e7(east), e7(north)] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        h.push(self.min_zoom);
        h.extend_from_slice(&e7(f64::midpoint(west, east)).to_le_bytes());
        h.extend_from_slice(&e7(f64::midpoint(south, north)).to_le_bytes());
        debug_assert_eq!(h.len(), HEADER_LEN);

        let tmp = self.path.with_extension("pmtiles.tmp");
        let write = || -> io::Result<()> {
            let mut out = BufWriter::new(File::create(&tmp)?);
            out.write_all(&h)?;
            out.write_all(&root)?;
            out.write_all(&metadata)?;
            out.write_all(&leaves)?;
            io::copy(&mut File::open(&self.data_path)?, &mut out)?;
            out.flush()?;
            drop(out);
            std::fs::rename(&tmp, &self.path)
        };
        let result = write().map_err(|e| io_err(&self.path, e));
        let _ = std::fs::remove_file(&self.data_path);
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result?;
        Ok(ArchiveStats {
            addressed_tiles: self.addressed,
            tile_entries: self.entries.len() as u64,
            tile_contents: self.contents.len() as u64,
            min_zoom: self.min_zoom,
            max_zoom: self.max_zoom,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveStats {
    pub addressed_tiles: u64,
    pub tile_entries: u64,
    pub tile_contents: u64,
    pub min_zoom: u8,
    pub max_zoom: u8,
}

/// The root directory, plus concatenated leaf directories when the root
/// alone would not fit in its budget.
fn build_directories(entries: &[Entry]) -> (Vec<u8>, Vec<u8>) {
    let root = encode_directory(entries);
    if root.len() <= ROOT_BUDGET {
        return (root, Vec::new());
    }
    // Same strategy as the reference implementation: grow leaves until
    // the root of pointers fits.
    let mut leaf_size = 4096usize;
    loop {
        let mut leaves = Vec::new();
        let mut pointers = Vec::new();
        for chunk in entries.chunks(leaf_size) {
            let leaf = encode_directory(chunk);
            pointers.push(Entry {
                tile_id: chunk[0].tile_id,
                offset: leaves.len() as u64,
                length: u32::try_from(leaf.len()).expect("leaf under 4 GiB"),
                run_length: 0, // 0 marks a pointer to a leaf directory
            });
            leaves.extend_from_slice(&leaf);
        }
        let root = encode_directory(&pointers);
        if root.len() <= ROOT_BUDGET {
            return (root, leaves);
        }
        leaf_size += leaf_size / 5;
    }
}

fn io_err(path: &Path, source: io::Error) -> PmTilesError {
    PmTilesError::Io {
        path: path.display().to_string(),
        source,
    }
}

/// Reads tiles from an archive written by any `PMTiles` v3 writer that uses
/// gzip or no internal compression.
pub struct Reader {
    file: BufReader<File>,
    path: PathBuf,
    root: Vec<Entry>,
    leaf_offset: u64,
    data_offset: u64,
    pub header: HeaderInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HeaderInfo {
    pub tile_type: u8,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub addressed_tiles: u64,
    pub clustered: bool,
    /// (west, south, east, north).
    pub bounds: (f64, f64, f64, f64),
    pub metadata: serde_json::Value,
}

impl Reader {
    /// Opens an archive and reads its header, root directory and metadata.
    ///
    /// # Errors
    /// Returns an error if the file is unreadable or not `PMTiles` v3.
    ///
    /// # Panics
    /// Never: header fields are read from a fixed-size buffer.
    pub fn open(path: &Path) -> Result<Self, PmTilesError> {
        let err = |e| io_err(path, e);
        let mut file = BufReader::new(File::open(path).map_err(err)?);
        let mut h = [0u8; HEADER_LEN];
        file.read_exact(&mut h).map_err(err)?;
        if &h[..7] != b"PMTiles" || h[7] != 3 {
            return Err(PmTilesError::Format("bad magic or version".into()));
        }
        let u = |i: usize| u64::from_le_bytes(h[8 + i * 8..16 + i * 8].try_into().unwrap());
        let i32_at =
            |o: usize| f64::from(i32::from_le_bytes(h[o..o + 4].try_into().unwrap())) / 1e7;
        let internal = h[97];
        if internal != COMPRESSION_GZIP {
            return Err(PmTilesError::Format(format!(
                "internal compression {internal} unsupported"
            )));
        }
        let read_at =
            |file: &mut BufReader<File>, off: u64, len: u64| -> Result<Vec<u8>, PmTilesError> {
                file.seek(SeekFrom::Start(off)).map_err(err)?;
                let mut buf = vec![
                    0u8;
                    usize::try_from(len).map_err(|_| PmTilesError::Format(
                        "section too large".into()
                    ))?
                ];
                file.read_exact(&mut buf).map_err(err)?;
                Ok(buf)
            };
        let root = decode_directory(&read_at(&mut file, u(0), u(1))?)?;
        let meta_raw = gunzip(&read_at(&mut file, u(2), u(3))?)?;
        let metadata = serde_json::from_slice(&meta_raw)
            .map_err(|e| PmTilesError::Format(format!("bad metadata JSON: {e}")))?;
        Ok(Self {
            file,
            path: path.to_owned(),
            root,
            leaf_offset: u(4),
            data_offset: u(6),
            header: HeaderInfo {
                tile_type: h[99],
                min_zoom: h[100],
                max_zoom: h[101],
                addressed_tiles: u(8),
                clustered: h[96] == 1,
                bounds: (i32_at(102), i32_at(106), i32_at(110), i32_at(114)),
                metadata,
            },
        })
    }

    /// The tile at (z, x, y), or `None` if the archive has none there.
    ///
    /// # Errors
    /// Returns an error on I/O failure or a corrupt directory.
    pub fn get(&mut self, z: u8, x: u32, y: u32) -> Result<Option<Vec<u8>>, PmTilesError> {
        let id = tile_id(z, x, y);
        let mut dir = self.root.clone();
        // Root, then at most a few levels of leaves.
        for _ in 0..4 {
            let Some(e) = find(&dir, id) else {
                return Ok(None);
            };
            let mut buf = vec![0u8; e.length as usize];
            if e.run_length == 0 {
                self.file
                    .seek(SeekFrom::Start(self.leaf_offset + e.offset))
                    .map_err(|err| io_err(&self.path, err))?;
                self.file
                    .read_exact(&mut buf)
                    .map_err(|err| io_err(&self.path, err))?;
                dir = decode_directory(&buf)?;
                continue;
            }
            self.file
                .seek(SeekFrom::Start(self.data_offset + e.offset))
                .map_err(|err| io_err(&self.path, err))?;
            self.file
                .read_exact(&mut buf)
                .map_err(|err| io_err(&self.path, err))?;
            return Ok(Some(buf));
        }
        Err(PmTilesError::Format("directory nesting too deep".into()))
    }
}

/// The entry covering `id`: an exact or run-length match, or the leaf
/// pointer whose range starts at or before it.
fn find(entries: &[Entry], id: u64) -> Option<Entry> {
    let i = match entries.binary_search_by_key(&id, |e| e.tile_id) {
        Ok(i) => i,
        Err(0) => return None,
        Err(i) => i - 1,
    };
    let e = entries[i];
    if e.run_length == 0 || id < e.tile_id + u64::from(e.run_length) {
        Some(e)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn info() -> ArchiveInfo {
        ArchiveInfo {
            tile_type: TileType::Jpeg,
            bounds: (-89.765, 43.385, -89.655, 43.44),
            metadata: json!({ "name": "test", "attribution": "USGS" }),
        }
    }

    #[test]
    fn tile_ids_match_the_reference_implementation() {
        // Vectors from the PMTiles spec's reference test suite.
        assert_eq!(tile_id(0, 0, 0), 0);
        assert_eq!(tile_id(1, 0, 0), 1);
        assert_eq!(tile_id(1, 0, 1), 2);
        assert_eq!(tile_id(1, 1, 1), 3);
        assert_eq!(tile_id(1, 1, 0), 4);
        assert_eq!(tile_id(2, 1, 3), 11);
        assert_eq!(tile_id(3, 3, 0), 26);
        assert_eq!(tile_id(20, 0, 0), 366_503_875_925);
        let max = (1 << 31) - 1;
        assert_eq!(tile_id(31, max, max), 4_611_686_018_427_387_903);
        assert_eq!(tile_id(31, 0, max), 3_074_457_345_618_258_602);
        assert_eq!(tile_id(31, max, 0), 6_148_914_691_236_517_204);
    }

    #[test]
    fn zoom_of_inverts_the_pyramid_offset() {
        for z in 0..=20u8 {
            let n = (1u32 << z) - 1;
            assert_eq!(zoom_of(tile_id(z, 0, 0)), z);
            assert_eq!(zoom_of(tile_id(z, n, 0)), z);
        }
    }

    #[test]
    fn varints_round_trip() {
        for v in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            let mut buf = Vec::new();
            push_varint(&mut buf, v);
            let mut pos = 0;
            assert_eq!(read_varint(&buf, &mut pos).unwrap(), v);
            assert_eq!(pos, buf.len());
        }
        assert!(read_varint(&[0x80], &mut 0).is_err());
    }

    #[test]
    fn directories_round_trip() {
        let entries = vec![
            Entry {
                tile_id: 5,
                offset: 0,
                length: 10,
                run_length: 1,
            },
            Entry {
                tile_id: 6,
                offset: 10,
                length: 20,
                run_length: 3,
            },
            Entry {
                tile_id: 20,
                offset: 0,
                length: 10,
                run_length: 1,
            }, // dedup'd
        ];
        assert_eq!(
            decode_directory(&encode_directory(&entries)).unwrap(),
            entries
        );
    }

    /// ((z, x, y), body)
    type TestTile = ((u8, u32, u32), Vec<u8>);

    fn write(dir: &Path, tiles: &[TestTile]) -> (PathBuf, ArchiveStats) {
        let path = dir.join("t.pmtiles");
        let mut sorted: Vec<_> = tiles
            .iter()
            .map(|((z, x, y), b)| (tile_id(*z, *x, *y), b.clone()))
            .collect();
        sorted.sort_by_key(|(id, _)| *id);
        let mut w = Writer::create(&path).unwrap();
        for (id, b) in &sorted {
            w.add(*id, b).unwrap();
        }
        let stats = w.finish(&info()).unwrap();
        (path, stats)
    }

    #[test]
    fn writes_and_reads_back_tiles_with_dedup_and_runs() {
        let dir = tempfile::tempdir().unwrap();
        let blank = vec![0u8; 50];
        let tiles = vec![
            ((13, 2000, 3000), b"tile-a".to_vec()),
            ((13, 2001, 3000), blank.clone()),
            ((13, 2001, 3001), blank.clone()),
            ((14, 4000, 6000), b"tile-b".to_vec()),
            ((14, 4001, 6000), blank.clone()),
        ];
        let (path, stats) = write(dir.path(), &tiles);
        assert_eq!(stats.addressed_tiles, 5);
        assert_eq!(stats.tile_contents, 3, "blank stored once");
        assert_eq!((stats.min_zoom, stats.max_zoom), (13, 14));

        let mut r = Reader::open(&path).unwrap();
        for ((z, x, y), bytes) in &tiles {
            assert_eq!(
                r.get(*z, *x, *y).unwrap().as_ref(),
                Some(bytes),
                "{z}/{x}/{y}"
            );
        }
        assert_eq!(r.get(13, 0, 0).unwrap(), None);
        assert_eq!(r.get(15, 8000, 12000).unwrap(), None);
        assert_eq!(r.header.metadata["name"], "test");
        assert_eq!(r.header.tile_type, TileType::Jpeg as u8);
        assert!(r.header.clustered);
        assert!((r.header.bounds.0 + 89.765).abs() < 1e-7);
        assert!(
            !path.with_extension("pmtiles.data.tmp").exists(),
            "staging removed"
        );
    }

    #[test]
    fn consecutive_identical_tiles_become_one_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.pmtiles");
        let mut w = Writer::create(&path).unwrap();
        for id in 100..110 {
            w.add(id, b"same").unwrap();
        }
        let stats = w.finish(&info()).unwrap();
        assert_eq!(
            (
                stats.addressed_tiles,
                stats.tile_entries,
                stats.tile_contents
            ),
            (10, 1, 1)
        );
    }

    #[test]
    fn large_archives_use_leaf_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.pmtiles");
        let mut w = Writer::create(&path).unwrap();
        // 40,000 distinct tiles with pseudo-random gaps and sizes (xorshift),
        // so the directory can't compress into a 16 KiB root.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut ids = Vec::new();
        let mut id = 1000u64;
        for i in 0..40_000u64 {
            id += 1 + next() % 500;
            ids.push(id);
            let len = 1 + usize::try_from(next() % 900).unwrap();
            w.add(id, &[&i.to_le_bytes()[..], &vec![7u8; len]].concat())
                .unwrap();
        }
        w.finish(&info()).unwrap();
        let mut r = Reader::open(&path).unwrap();
        assert!(
            r.root.iter().all(|e| e.run_length == 0),
            "root holds only leaf pointers"
        );
        assert!(r.root.len() > 1);
        for i in [0usize, 1, 4095, 4096, 20_000, 39_999] {
            let got = read_by_id(&mut r, ids[i]).unwrap();
            assert_eq!(got[..8], (i as u64).to_le_bytes(), "tile {i}");
        }
        assert_eq!(read_by_id(&mut r, ids[10] + 1), None, "between tiles");
    }

    /// Reads a tile by raw id (the test above uses ids, not coordinates).
    fn read_by_id(r: &mut Reader, id: u64) -> Option<Vec<u8>> {
        let mut dir = r.root.clone();
        loop {
            let e = find(&dir, id)?;
            let base = if e.run_length == 0 {
                r.leaf_offset
            } else {
                r.data_offset
            };
            r.file.seek(SeekFrom::Start(base + e.offset)).unwrap();
            let mut buf = vec![0u8; e.length as usize];
            r.file.read_exact(&mut buf).unwrap();
            if e.run_length == 0 {
                dir = decode_directory(&buf).unwrap();
            } else {
                return Some(buf);
            }
        }
    }

    #[test]
    fn output_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let tiles = vec![((13, 1, 1), b"a".to_vec()), ((13, 1, 2), b"b".to_vec())];
        let (p1, _) = write(dir.path(), &tiles);
        let first = std::fs::read(&p1).unwrap();
        let (p2, _) = write(dir.path(), &tiles);
        assert_eq!(first, std::fs::read(p2).unwrap());
    }

    #[test]
    fn rejects_out_of_order_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = Writer::create(&dir.path().join("o.pmtiles")).unwrap();
        w.add(10, b"x").unwrap();
        assert!(matches!(
            w.add(10, b"y"),
            Err(PmTilesError::OutOfOrder { .. })
        ));
        assert!(matches!(
            w.add(3, b"y"),
            Err(PmTilesError::OutOfOrder { .. })
        ));
        let empty = Writer::create(&dir.path().join("e.pmtiles")).unwrap();
        assert!(empty.finish(&info()).is_err());
    }

    #[test]
    fn rejects_files_that_are_not_pmtiles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.pmtiles");
        std::fs::write(&path, vec![0u8; 200]).unwrap();
        assert!(matches!(Reader::open(&path), Err(PmTilesError::Format(_))));
    }
}
