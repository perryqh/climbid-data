//! Writes a snapshot file: every area below a root, as the API sent it, keyed
//! by UUID. [`MemorySource::from_snapshot`](super::MemorySource::from_snapshot)
//! reads it back, so tests and `--snapshot` builds run offline.
//!
//! ```json
//! {"areas": {"<uuid>": {...}, ...}, "fetched_at": "2026-12-04T19:00:00Z",
//!  "license": "CC0-1.0", "root": "<uuid>", "source": "https://api.openbeta.io/"}
//! ```
//!
//! Keys are sorted and indented by one space, so a refresh diffs readably.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Map, Value};

use super::{AreaSource, OpenBetaError, http::DEFAULT_URL};

/// Fetches every area below `root` (breadth first, each once) and returns the
/// snapshot document. `on_area` sees each area's name as it arrives.
///
/// # Errors
/// Fails on the first area that cannot be fetched.
pub fn snapshot(
    source: &mut (impl AreaSource + ?Sized),
    root: &str,
    fetched_at: &str,
    mut on_area: impl FnMut(usize, &str),
) -> Result<Value, OpenBetaError> {
    let mut areas = Map::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from([root.to_owned()]);
    while let Some(uuid) = queue.pop_front() {
        if !seen.insert(uuid.clone()) {
            continue;
        }
        let area = source.fetch_area(&uuid)?;
        on_area(areas.len() + 1, &area.area_name);
        queue.extend(area.children.iter().map(|c| c.uuid.clone()));
        let value = serde_json::to_value(&area).map_err(|source| OpenBetaError::Json {
            uuid: uuid.clone(),
            source,
        })?;
        areas.insert(uuid, value);
    }
    let mut doc = Map::new();
    doc.insert("areas".into(), Value::Object(areas));
    doc.insert("fetched_at".into(), fetched_at.into());
    doc.insert("license".into(), "CC0-1.0".into());
    doc.insert("root".into(), root.into());
    doc.insert("source".into(), DEFAULT_URL.into());
    Ok(Value::Object(doc))
}

/// Writes `doc` to `path` (sorted keys, one-space indent, trailing newline),
/// through a temporary file so a failed run leaves the old snapshot intact.
///
/// # Errors
/// Fails if the file cannot be written.
pub fn write_snapshot(path: &Path, doc: &Value) -> Result<(), OpenBetaError> {
    let io = |p: &Path, source| OpenBetaError::Io {
        path: p.display().to_string(),
        source,
    };
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut out,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    doc.serialize(&mut ser)
        .map_err(|source| OpenBetaError::Json {
            uuid: format!("snapshot {}", path.display()),
            source,
        })?;
    out.push(b'\n');
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, out).map_err(|e| io(&tmp, e))?;
    fs::rename(&tmp, path).map_err(|e| io(path, e))
}

/// `now` as `YYYY-MM-DDTHH:MM:SSZ` (UTC), for `fetched_at`.
#[must_use]
pub fn utc_timestamp(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::openbeta::MemorySource;
    use crate::openbeta::tests::{area, climb};

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/openbeta/devils_lake.json")
    }

    #[test]
    fn rewriting_the_checked_in_snapshot_gives_the_same_document() {
        let original: Value =
            serde_json::from_str(&fs::read_to_string(fixture()).unwrap()).unwrap();
        let root = original["root"].as_str().unwrap();
        let fetched_at = original["fetched_at"].as_str().unwrap();
        let mut src = MemorySource::from_snapshot(&fixture()).unwrap();
        let mut names = 0;
        let doc = snapshot(&mut src, root, fetched_at, |_, _| names += 1).unwrap();
        assert_eq!(doc, original);
        assert_eq!(names, original["areas"].as_object().unwrap().len());
    }

    #[test]
    fn writes_a_file_that_reads_back() {
        let mut src = MemorySource::new([
            area("root", &["leaf", "shared"], vec![]),
            area("leaf", &["shared"], vec![climb("c1")]),
            area("other", &["shared"], vec![]),
            area("shared", &[], vec![]),
        ]);
        let doc = snapshot(&mut src, "root", "2026-12-04T19:00:00Z", |_, _| {}).unwrap();
        // Only what's below the root, each area once.
        let keys: Vec<_> = doc["areas"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["leaf", "root", "shared"]);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snap.json");
        write_snapshot(&path, &doc).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("{\n \"areas\": {\n  \"leaf\": {"),
            "{text}"
        );
        assert!(text.ends_with("}\n"));
        assert!(!dir.path().join("snap.json.tmp").exists());

        let mut back = MemorySource::from_snapshot(&path).unwrap();
        assert_eq!(back.fetch_area("leaf").unwrap().climbs[0].name, "Climb c1");
        assert!(matches!(
            back.fetch_area("other"),
            Err(OpenBetaError::NotFound(_))
        ));
    }

    #[test]
    fn a_missing_area_fails_the_snapshot() {
        let mut src = MemorySource::new([area("root", &["gone"], vec![])]);
        let err = snapshot(&mut src, "root", "t", |_, _| {}).unwrap_err();
        assert!(matches!(err, OpenBetaError::NotFound(u) if u == "gone"));
    }

    #[test]
    fn timestamps_are_utc_iso() {
        assert_eq!(utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + Duration::from_hours(499_003); // 2026-12-04 19:00 UTC
        assert_eq!(utc_timestamp(t), "2026-12-04T19:00:00Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_825_599); // 2000-02-29 11:59:59
        assert_eq!(utc_timestamp(leap), "2000-02-29T11:59:59Z");
    }
}
