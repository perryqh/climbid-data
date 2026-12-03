//! Offline sources: an in-memory map (loaded from a snapshot file) and a
//! read-through directory cache of raw responses.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{Area, AreaSource, OpenBetaError};

/// Areas held in memory, keyed by UUID. Built from a snapshot file written by
/// `scripts/snapshot_openbeta.py`, or from areas directly in tests.
#[derive(Debug, Default)]
pub struct MemorySource {
    areas: HashMap<String, Area>,
}

#[derive(Deserialize)]
struct Snapshot {
    areas: HashMap<String, Area>,
}

impl MemorySource {
    #[must_use]
    pub fn new(areas: impl IntoIterator<Item = Area>) -> Self {
        Self {
            areas: areas.into_iter().map(|a| (a.uuid.clone(), a)).collect(),
        }
    }

    /// Loads a snapshot file (`{"areas": {uuid: area, ...}, ...}`).
    ///
    /// # Errors
    /// Returns an error if the file cannot be read or parsed.
    pub fn from_snapshot(path: &Path) -> Result<Self, OpenBetaError> {
        let text = fs::read_to_string(path).map_err(|source| OpenBetaError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let snap: Snapshot = serde_json::from_str(&text).map_err(|source| OpenBetaError::Json {
            uuid: format!("snapshot {}", path.display()),
            source,
        })?;
        Ok(Self { areas: snap.areas })
    }
}

impl AreaSource for MemorySource {
    fn fetch_area(&mut self, uuid: &str) -> Result<Area, OpenBetaError> {
        self.areas
            .get(uuid)
            .cloned()
            .ok_or_else(|| OpenBetaError::NotFound(uuid.to_owned()))
    }
}

/// Read-through cache: one `<uuid>.json` per area under `dir`. Hits never
/// touch the network, so a second build is fast and works offline. With no
/// upstream source the cache is offline-only and a miss is an error.
pub struct DiskCache<S> {
    dir: PathBuf,
    upstream: Option<S>,
    hits: usize,
    misses: usize,
}

impl<S: AreaSource> DiskCache<S> {
    /// A cache that fetches misses from `upstream` and stores them.
    pub fn new(dir: impl Into<PathBuf>, upstream: S) -> Self {
        Self {
            dir: dir.into(),
            upstream: Some(upstream),
            hits: 0,
            misses: 0,
        }
    }

    /// A cache that never fetches: misses fail with
    /// [`OpenBetaError::NotCached`].
    pub fn offline(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            upstream: None,
            hits: 0,
            misses: 0,
        }
    }

    /// (hits, misses) so far.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        (self.hits, self.misses)
    }

    fn path_for(&self, uuid: &str) -> PathBuf {
        self.dir.join(format!("{uuid}.json"))
    }

    fn io(path: &Path, source: std::io::Error) -> OpenBetaError {
        OpenBetaError::Io {
            path: path.display().to_string(),
            source,
        }
    }

    fn store(&self, area: &Area) -> Result<(), OpenBetaError> {
        fs::create_dir_all(&self.dir).map_err(|e| Self::io(&self.dir, e))?;
        let path = self.path_for(&area.uuid);
        // Write then rename, so an interrupted run never leaves a truncated
        // file that later reads as a corrupt hit.
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_vec_pretty(area).map_err(|source| OpenBetaError::Json {
            uuid: area.uuid.clone(),
            source,
        })?;
        fs::write(&tmp, json).map_err(|e| Self::io(&tmp, e))?;
        fs::rename(&tmp, &path).map_err(|e| Self::io(&path, e))
    }
}

impl<S: AreaSource> AreaSource for DiskCache<S> {
    fn fetch_area(&mut self, uuid: &str) -> Result<Area, OpenBetaError> {
        // UUIDs come from the API and the config; still, never let one name
        // a path outside the cache directory.
        if uuid.is_empty() || !uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(OpenBetaError::NotFound(uuid.to_owned()));
        }
        let path = self.path_for(uuid);
        match fs::read(&path) {
            Ok(bytes) => {
                self.hits += 1;
                return serde_json::from_slice(&bytes).map_err(|source| OpenBetaError::Json {
                    uuid: uuid.to_owned(),
                    source,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Self::io(&path, e)),
        }
        self.misses += 1;
        let Some(upstream) = self.upstream.as_mut() else {
            return Err(OpenBetaError::NotCached(uuid.to_owned()));
        };
        let area = upstream.fetch_area(uuid)?;
        self.store(&area)?;
        Ok(area)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openbeta::tests::{area, climb};

    /// Counts upstream calls so tests can prove hits skip it.
    struct Counting {
        inner: MemorySource,
        calls: usize,
    }

    impl AreaSource for Counting {
        fn fetch_area(&mut self, uuid: &str) -> Result<Area, OpenBetaError> {
            self.calls += 1;
            self.inner.fetch_area(uuid)
        }
    }

    const ROOT: &str = "0000aaaa-0000-0000-0000-000000000000";

    #[test]
    fn misses_fetch_and_store_then_hits_skip_upstream() {
        let dir = tempfile::tempdir().unwrap();
        let upstream = Counting {
            inner: MemorySource::new([area(ROOT, &[], vec![climb("c1")])]),
            calls: 0,
        };
        let mut cache = DiskCache::new(dir.path(), upstream);

        let first = cache.fetch_area(ROOT).unwrap();
        let second = cache.fetch_area(ROOT).unwrap();
        assert_eq!(first, second);
        assert_eq!(cache.stats(), (1, 1));
        assert_eq!(cache.upstream.as_ref().unwrap().calls, 1);
        assert!(dir.path().join(format!("{ROOT}.json")).exists());
    }

    #[test]
    fn offline_cache_reads_what_an_online_one_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let mut online = DiskCache::new(dir.path(), MemorySource::new([area(ROOT, &[], vec![])]));
        let written = online.fetch_area(ROOT).unwrap();

        let mut offline = DiskCache::<MemorySource>::offline(dir.path());
        assert_eq!(offline.fetch_area(ROOT).unwrap(), written);
    }

    #[test]
    fn offline_miss_is_not_cached_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut offline = DiskCache::<MemorySource>::offline(dir.path());
        assert!(matches!(
            offline.fetch_area(ROOT),
            Err(OpenBetaError::NotCached(id)) if id == ROOT
        ));
    }

    #[test]
    fn upstream_errors_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DiskCache::new(dir.path(), MemorySource::default());
        assert!(matches!(
            cache.fetch_area(ROOT),
            Err(OpenBetaError::NotFound(_))
        ));
        assert_eq!(fs::read_dir(dir.path()).map_or(0, Iterator::count), 0);
    }

    #[test]
    fn corrupt_cache_file_is_an_error_not_a_refetch() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(format!("{ROOT}.json")), b"{not json").unwrap();
        let mut cache = DiskCache::new(dir.path(), MemorySource::new([area(ROOT, &[], vec![])]));
        assert!(matches!(
            cache.fetch_area(ROOT),
            Err(OpenBetaError::Json { .. })
        ));
    }

    #[test]
    fn rejects_uuids_that_could_escape_the_cache_dir() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DiskCache::<MemorySource>::offline(dir.path());
        for bad in ["../etc/passwd", "", "a/b"] {
            assert!(matches!(
                cache.fetch_area(bad),
                Err(OpenBetaError::NotFound(_))
            ));
        }
    }

    #[test]
    fn loads_the_checked_in_snapshot() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/openbeta/devils_lake.json");
        let mut src = MemorySource::from_snapshot(&path).unwrap();
        let root = src
            .fetch_area("bf4481e8-d698-5b5f-a46d-81f807c26d7d")
            .unwrap();
        assert_eq!(root.area_name, "Devil's Lake");
    }
}
