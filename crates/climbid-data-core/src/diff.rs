//! `climbid-data diff`: what changed between two `pack.db` files.
//!
//! Area and climb ids are `OpenBeta` UUIDs, and anything outside the pack
//! that points at a climb (a saved route line, say) holds that UUID. When
//! `OpenBeta` deletes or merges a climb, its UUID disappears from the next
//! pack and those references dangle. Run this before installing a new pack
//! to see which ids went away, and which new climbs in the same area look
//! like their replacements.
//!
//! Only the `area` and `climb` tables are compared, by UUID. They have the
//! same columns in every pack schema version so far, so packs of different
//! versions can be compared.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum DiffError {
    #[error("{path}: no such file")]
    Missing { path: String },
    #[error("{path}: {source}")]
    Sqlite {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("{path}: not a pack.db (no {table} table)")]
    NotAPack { path: String, table: &'static str },
}

/// Counts and identity of one side of the diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackSummary {
    /// `pack_meta.schema_version`, absent in packs built before 2026-12-03.
    pub schema_version: Option<String>,
    pub root_uuid: Option<String>,
    pub areas: usize,
    pub climbs: usize,
}

/// A climb or area as the diff reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub uuid: String,
    pub name: String,
    /// The parent area's UUID (a climb's area, an area's parent).
    pub parent_uuid: Option<String>,
    /// The parent area's name, from the pack the item is in.
    pub parent_name: Option<String>,
}

/// A climb or area that is in the old pack and not in the new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Removed {
    #[serde(flatten)]
    pub item: Item,
    /// UUIDs of items added under the same parent with the same name
    /// (ignoring case, spaces and punctuation): likely the same climb or area
    /// under a new id, e.g. after a merge in `OpenBeta`.
    pub likely_replaced_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Renamed {
    pub uuid: String,
    pub old_name: String,
    pub new_name: String,
    pub parent_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    pub uuid: String,
    pub name: String,
    pub old_parent_uuid: Option<String>,
    pub old_parent_name: Option<String>,
    pub new_parent_uuid: Option<String>,
    pub new_parent_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Regraded {
    pub uuid: String,
    pub name: String,
    pub old_grade: Option<String>,
    pub new_grade: Option<String>,
}

/// Everything that changed, each list sorted by parent name, name, then
/// UUID, so the output is stable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackDiff {
    pub old: PackSummary,
    pub new: PackSummary,
    pub removed_climbs: Vec<Removed>,
    pub added_climbs: Vec<Item>,
    pub renamed_climbs: Vec<Renamed>,
    pub moved_climbs: Vec<Moved>,
    pub regraded_climbs: Vec<Regraded>,
    pub removed_areas: Vec<Removed>,
    pub added_areas: Vec<Item>,
    pub renamed_areas: Vec<Renamed>,
    pub moved_areas: Vec<Moved>,
}

impl PackDiff {
    /// True when an id in the old pack is gone from the new one, so anything
    /// that refers to it needs attention before the new pack is used.
    #[must_use]
    pub fn removes_ids(&self) -> bool {
        !self.removed_climbs.is_empty() || !self.removed_areas.is_empty()
    }

    /// True when nothing that the diff compares changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.removed_climbs.is_empty()
            && self.added_climbs.is_empty()
            && self.renamed_climbs.is_empty()
            && self.moved_climbs.is_empty()
            && self.regraded_climbs.is_empty()
            && self.removed_areas.is_empty()
            && self.added_areas.is_empty()
            && self.renamed_areas.is_empty()
            && self.moved_areas.is_empty()
    }

    /// The diff as Markdown, for a terminal or release notes.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        let side = |label: &str, p: &PackSummary| {
            format!(
                "- {label}: {} areas, {} climbs, schema {}\n",
                p.areas,
                p.climbs,
                p.schema_version.as_deref().unwrap_or("unknown")
            )
        };
        s.push_str(&side("Old", &self.old));
        s.push_str(&side("New", &self.new));
        if self.old.root_uuid != self.new.root_uuid {
            let _ = writeln!(
                s,
                "\n**Warning:** the packs have different roots ({} and {}), so most \
                 differences below are expected.",
                self.old.root_uuid.as_deref().unwrap_or("unknown"),
                self.new.root_uuid.as_deref().unwrap_or("unknown")
            );
        }
        if self.is_empty() {
            s.push_str("\nNo areas or climbs changed.\n");
            return s;
        }
        removed_section(&mut s, "Removed climbs", &self.removed_climbs);
        renamed_section(&mut s, "Renamed climbs", &self.renamed_climbs);
        moved_section(&mut s, "Moved climbs", &self.moved_climbs);
        if !self.regraded_climbs.is_empty() {
            heading(&mut s, "Regraded climbs", self.regraded_climbs.len());
            for r in &self.regraded_climbs {
                let _ = writeln!(
                    s,
                    "- {} `{}`: {} → {}",
                    r.name,
                    r.uuid,
                    r.old_grade.as_deref().unwrap_or("none"),
                    r.new_grade.as_deref().unwrap_or("none")
                );
            }
        }
        added_section(&mut s, "Added climbs", &self.added_climbs);
        removed_section(&mut s, "Removed areas", &self.removed_areas);
        renamed_section(&mut s, "Renamed areas", &self.renamed_areas);
        moved_section(&mut s, "Moved areas", &self.moved_areas);
        added_section(&mut s, "Added areas", &self.added_areas);
        s
    }
}

fn heading(s: &mut String, title: &str, n: usize) {
    let _ = writeln!(s, "\n## {title} ({n})\n");
}

fn in_parent(name: Option<&str>) -> String {
    name.map_or_else(String::new, |n| format!(" in {n}"))
}

fn removed_section(s: &mut String, title: &str, items: &[Removed]) {
    if items.is_empty() {
        return;
    }
    heading(s, title, items.len());
    for r in items {
        let _ = write!(
            s,
            "- {} `{}`{}",
            r.item.name,
            r.item.uuid,
            in_parent(r.item.parent_name.as_deref())
        );
        if !r.likely_replaced_by.is_empty() {
            let ids: Vec<String> = r
                .likely_replaced_by
                .iter()
                .map(|u| format!("`{u}`"))
                .collect();
            let _ = write!(s, ", likely replaced by {}", ids.join(", "));
        }
        s.push('\n');
    }
}

fn renamed_section(s: &mut String, title: &str, items: &[Renamed]) {
    if items.is_empty() {
        return;
    }
    heading(s, title, items.len());
    for r in items {
        let _ = writeln!(
            s,
            "- {} → {} `{}`{}",
            r.old_name,
            r.new_name,
            r.uuid,
            in_parent(r.parent_name.as_deref())
        );
    }
}

fn moved_section(s: &mut String, title: &str, items: &[Moved]) {
    if items.is_empty() {
        return;
    }
    heading(s, title, items.len());
    for m in items {
        let _ = writeln!(
            s,
            "- {} `{}`: {} → {}",
            m.name,
            m.uuid,
            m.old_parent_name.as_deref().unwrap_or("(top)"),
            m.new_parent_name.as_deref().unwrap_or("(top)")
        );
    }
}

fn added_section(s: &mut String, title: &str, items: &[Item]) {
    if items.is_empty() {
        return;
    }
    heading(s, title, items.len());
    for i in items {
        let _ = writeln!(
            s,
            "- {} `{}`{}",
            i.name,
            i.uuid,
            in_parent(i.parent_name.as_deref())
        );
    }
}

/// One row of `area` or `climb`, keyed by UUID in [`Side`].
#[derive(Debug, Clone)]
struct Row {
    name: String,
    parent: Option<String>,
    grade: Option<String>,
}

struct Side {
    summary: PackSummary,
    areas: BTreeMap<String, Row>,
    climbs: BTreeMap<String, Row>,
}

impl Side {
    fn area_name(&self, uuid: Option<&str>) -> Option<String> {
        uuid.and_then(|u| self.areas.get(u)).map(|a| a.name.clone())
    }

    fn item(&self, uuid: &str, row: &Row) -> Item {
        Item {
            uuid: uuid.to_owned(),
            name: row.name.clone(),
            parent_uuid: row.parent.clone(),
            parent_name: self.area_name(row.parent.as_deref()),
        }
    }
}

/// Compares two `pack.db` files. Neither is modified.
///
/// # Errors
/// Returns an error if either file is missing, is not a `SQLite` database, or
/// lacks the `area` or `climb` table.
pub fn diff_files(old: &Path, new: &Path) -> Result<PackDiff, DiffError> {
    Ok(diff_sides(&read_side(old)?, &read_side(new)?))
}

/// Compares two open pack databases.
///
/// # Errors
/// Returns an error if either lacks the `area` or `climb` table, or a query
/// fails.
pub fn diff_connections(old: &Connection, new: &Connection) -> Result<PackDiff, DiffError> {
    let old = load(old, "old").map_err(|e| e.at("old"))?;
    let new = load(new, "new").map_err(|e| e.at("new"))?;
    Ok(diff_sides(&old, &new))
}

impl DiffError {
    fn at(self, path: &str) -> Self {
        match self {
            DiffError::Sqlite { source, .. } => DiffError::Sqlite {
                path: path.to_owned(),
                source,
            },
            other => other,
        }
    }
}

fn read_side(path: &Path) -> Result<Side, DiffError> {
    let shown = path.display().to_string();
    if !path.is_file() {
        return Err(DiffError::Missing { path: shown });
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|source| DiffError::Sqlite {
        path: shown.clone(),
        source,
    })?;
    load(&conn, &shown)
}

fn load(conn: &Connection, shown: &str) -> Result<Side, DiffError> {
    let sql_err = |source| DiffError::Sqlite {
        path: shown.to_owned(),
        source,
    };
    for table in ["area", "climb"] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        if n == 0 {
            return Err(DiffError::NotAPack {
                path: shown.to_owned(),
                table,
            });
        }
    }
    let has_meta: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'pack_meta'",
            [],
            |r| r.get(0),
        )
        .map_err(sql_err)?;
    let meta = |key: &str| -> Result<Option<String>, DiffError> {
        if has_meta == 0 {
            return Ok(None);
        }
        conn.query_row("SELECT value FROM pack_meta WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()
        .map(Option::flatten)
        .map_err(sql_err)
    };
    let rows = |sql: &str| -> Result<BTreeMap<String, Row>, DiffError> {
        let mut stmt = conn.prepare(sql).map_err(sql_err)?;
        let iter = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    Row {
                        name: r.get(1)?,
                        parent: r.get(2)?,
                        grade: r.get(3)?,
                    },
                ))
            })
            .map_err(sql_err)?;
        iter.collect::<Result<_, _>>().map_err(sql_err)
    };
    let areas = rows("SELECT uuid, name, parent_uuid, NULL FROM area")?;
    let climbs = rows("SELECT uuid, name, area_uuid, yds_grade FROM climb")?;
    Ok(Side {
        summary: PackSummary {
            schema_version: meta("schema_version")?,
            root_uuid: meta("root_uuid")?,
            areas: areas.len(),
            climbs: climbs.len(),
        },
        areas,
        climbs,
    })
}

/// Lowercase letters and digits only, so "The Pine Crack" and
/// "the pine-crack" match.
fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

struct TableDiff {
    removed: Vec<Removed>,
    added: Vec<Item>,
    renamed: Vec<Renamed>,
    moved: Vec<Moved>,
}

fn diff_table(
    old: &Side,
    new: &Side,
    old_rows: &BTreeMap<String, Row>,
    new_rows: &BTreeMap<String, Row>,
) -> TableDiff {
    let added: Vec<Item> = new_rows
        .iter()
        .filter(|(uuid, _)| !old_rows.contains_key(*uuid))
        .map(|(uuid, row)| new.item(uuid, row))
        .collect();

    // Added items by (parent, normalized name), to suggest replacements. A
    // parent that was itself replaced has a new UUID, so match on the
    // parent's name as well.
    let mut by_parent: HashMap<(Option<&str>, String), Vec<&str>> = HashMap::new();
    let mut by_parent_name: HashMap<(Option<String>, String), Vec<&str>> = HashMap::new();
    for item in &added {
        let key = normalize(&item.name);
        by_parent
            .entry((item.parent_uuid.as_deref(), key.clone()))
            .or_default()
            .push(&item.uuid);
        by_parent_name
            .entry((item.parent_name.as_deref().map(normalize), key))
            .or_default()
            .push(&item.uuid);
    }

    let mut removed = Vec::new();
    let mut renamed = Vec::new();
    let mut moved = Vec::new();
    for (uuid, o) in old_rows {
        let Some(n) = new_rows.get(uuid) else {
            let item = old.item(uuid, o);
            let key = normalize(&o.name);
            let mut likely: Vec<String> = by_parent
                .get(&(o.parent.as_deref(), key.clone()))
                .or_else(|| by_parent_name.get(&(item.parent_name.as_deref().map(normalize), key)))
                .map_or_else(Vec::new, |v| v.iter().map(|s| (*s).to_owned()).collect());
            likely.sort();
            removed.push(Removed {
                item,
                likely_replaced_by: likely,
            });
            continue;
        };
        if o.name != n.name {
            renamed.push(Renamed {
                uuid: uuid.clone(),
                old_name: o.name.clone(),
                new_name: n.name.clone(),
                parent_name: new.area_name(n.parent.as_deref()),
            });
        }
        if o.parent != n.parent {
            moved.push(Moved {
                uuid: uuid.clone(),
                name: n.name.clone(),
                old_parent_uuid: o.parent.clone(),
                old_parent_name: old.area_name(o.parent.as_deref()),
                new_parent_uuid: n.parent.clone(),
                new_parent_name: new.area_name(n.parent.as_deref()),
            });
        }
    }

    let mut out = TableDiff {
        removed,
        added,
        renamed,
        moved,
    };
    out.removed
        .sort_by(|a, b| item_key(&a.item).cmp(&item_key(&b.item)));
    out.added.sort_by(|a, b| item_key(a).cmp(&item_key(b)));
    out.renamed.sort_by(|a, b| {
        (&a.parent_name, &a.new_name, &a.uuid).cmp(&(&b.parent_name, &b.new_name, &b.uuid))
    });
    out.moved
        .sort_by(|a, b| (&a.name, &a.uuid).cmp(&(&b.name, &b.uuid)));
    out
}

fn item_key(i: &Item) -> (&Option<String>, &str, &str) {
    (&i.parent_name, &i.name, &i.uuid)
}

fn diff_sides(old: &Side, new: &Side) -> PackDiff {
    let climbs = diff_table(old, new, &old.climbs, &new.climbs);
    let areas = diff_table(old, new, &old.areas, &new.areas);
    let mut regraded: Vec<Regraded> = old
        .climbs
        .iter()
        .filter_map(|(uuid, o)| {
            let n = new.climbs.get(uuid)?;
            (o.grade != n.grade).then(|| Regraded {
                uuid: uuid.clone(),
                name: n.name.clone(),
                old_grade: o.grade.clone(),
                new_grade: n.grade.clone(),
            })
        })
        .collect();
    regraded.sort_by(|a, b| (&a.name, &a.uuid).cmp(&(&b.name, &b.uuid)));
    PackDiff {
        old: old.summary.clone(),
        new: new.summary.clone(),
        removed_climbs: climbs.removed,
        added_climbs: climbs.added,
        renamed_climbs: climbs.renamed,
        moved_climbs: climbs.moved,
        regraded_climbs: regraded,
        removed_areas: areas.removed,
        added_areas: areas.added,
        renamed_areas: areas.renamed,
        moved_areas: areas.moved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openbeta::tests::{area, climb};
    use crate::openbeta::{Area, AreaTree, ChildRef, Grades, MemorySource, walk};
    use crate::packdb;

    fn db(tree: &AreaTree) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        packdb::write_to(&mut conn, tree).unwrap();
        conn
    }

    /// root → {east, west}; east has c1 "Pine Crack" (5.7) and c2 "Climb c2";
    /// west has c3 "Climb c3".
    fn base() -> AreaTree {
        tree(|_| {})
    }

    fn named(mut a: Area, name: &str) -> Area {
        a.area_name = name.to_owned();
        a
    }

    fn tree(edit: impl FnOnce(&mut Vec<Area>)) -> AreaTree {
        let mut c1 = climb("c1");
        c1.name = "Pine Crack".to_owned();
        let mut areas = vec![
            named(area("root", &["east", "west"], vec![]), "root"),
            named(area("east", &[], vec![c1, climb("c2")]), "east"),
            named(area("west", &[], vec![climb("c3")]), "west"),
        ];
        edit(&mut areas);
        let mut src = MemorySource::new(areas);
        walk(&mut src, "root", |_| {}).unwrap()
    }

    fn diff(old: &AreaTree, new: &AreaTree) -> PackDiff {
        diff_connections(&db(old), &db(new)).unwrap()
    }

    fn uuids<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<&'a str> {
        items.into_iter().map(|i| i.uuid.as_str()).collect()
    }

    #[test]
    fn identical_packs_have_no_changes() {
        let d = diff(&base(), &base());
        assert!(d.is_empty());
        assert!(!d.removes_ids());
        assert_eq!(d.old, d.new);
        assert_eq!(d.old.areas, 3);
        assert_eq!(d.old.climbs, 3);
        assert_eq!(d.old.schema_version.as_deref(), Some("3"));
        assert_eq!(d.old.root_uuid.as_deref(), Some("root"));
        assert!(d.to_markdown().contains("No areas or climbs changed."));
    }

    #[test]
    fn reports_removed_and_added_climbs() {
        let new = tree(|a| {
            a[2].climbs.clear();
            a[2].climbs.push(climb("c4"));
        });
        let d = diff(&base(), &new);
        assert!(d.removes_ids());
        assert_eq!(uuids(d.removed_climbs.iter().map(|r| &r.item)), ["c3"]);
        assert_eq!(
            d.removed_climbs[0].item.parent_name.as_deref(),
            Some("west")
        );
        assert_eq!(d.removed_climbs[0].likely_replaced_by, Vec::<String>::new());
        assert_eq!(uuids(&d.added_climbs), ["c4"]);
        assert_eq!(d.new.climbs, 3);
    }

    #[test]
    fn a_same_name_climb_in_the_same_area_is_a_likely_replacement() {
        // OpenBeta merged c1 into a new record with the same name.
        let new = tree(|a| {
            let mut merged = climb("c1-new");
            merged.name = "pine-crack".to_owned();
            a[1].climbs.remove(0);
            a[1].climbs.push(merged);
        });
        let d = diff(&base(), &new);
        assert_eq!(d.removed_climbs.len(), 1);
        assert_eq!(d.removed_climbs[0].likely_replaced_by, ["c1-new"]);
        let md = d.to_markdown();
        assert!(
            md.contains("- Pine Crack `c1` in east, likely replaced by `c1-new`"),
            "{md}"
        );
    }

    #[test]
    fn a_same_name_climb_in_another_area_is_not_a_replacement() {
        let new = tree(|a| {
            let mut other = climb("c9");
            other.name = "Pine Crack".to_owned();
            a[1].climbs.remove(0);
            a[2].climbs.push(other);
        });
        let d = diff(&base(), &new);
        assert_eq!(d.removed_climbs[0].likely_replaced_by, Vec::<String>::new());
    }

    #[test]
    fn replacement_is_found_when_the_area_was_replaced_too() {
        // Both the area and its climb got new UUIDs but kept their names.
        let new = tree(|a| {
            let mut east = a.remove(1);
            east.uuid = "east-new".to_owned();
            for c in &mut east.climbs {
                c.uuid = format!("{}-new", c.uuid);
            }
            a[0].children = ["east-new", "west"]
                .map(|uuid| ChildRef {
                    uuid: uuid.to_owned(),
                })
                .into();
            a.push(east);
        });
        let d = diff(&base(), &new);
        let c1 = d
            .removed_climbs
            .iter()
            .find(|r| r.item.uuid == "c1")
            .unwrap();
        assert_eq!(c1.likely_replaced_by, ["c1-new"]);
        assert_eq!(d.removed_areas.len(), 1);
        assert_eq!(d.removed_areas[0].likely_replaced_by, ["east-new"]);
        assert_eq!(uuids(&d.added_areas), ["east-new"]);
    }

    #[test]
    fn reports_renamed_moved_and_regraded_climbs() {
        let new = tree(|a| {
            let mut c1 = a[1].climbs.remove(0);
            c1.name = "Pine Crack Direct".to_owned();
            c1.grades = Some(Grades {
                yds: Some("5.8".to_owned()),
            });
            a[2].climbs.push(c1);
        });
        let d = diff(&base(), &new);
        assert!(!d.removes_ids());
        assert_eq!(d.renamed_climbs.len(), 1);
        let r = &d.renamed_climbs[0];
        assert_eq!(
            (r.old_name.as_str(), r.new_name.as_str()),
            ("Pine Crack", "Pine Crack Direct")
        );
        assert_eq!(r.parent_name.as_deref(), Some("west"));
        assert_eq!(d.moved_climbs.len(), 1);
        let m = &d.moved_climbs[0];
        assert_eq!(m.old_parent_name.as_deref(), Some("east"));
        assert_eq!(m.new_parent_name.as_deref(), Some("west"));
        assert_eq!(d.regraded_climbs.len(), 1);
        let g = &d.regraded_climbs[0];
        assert_eq!(
            (g.old_grade.as_deref(), g.new_grade.as_deref()),
            (Some("5.7"), Some("5.8"))
        );
        let md = d.to_markdown();
        assert!(md.contains("## Renamed climbs (1)"), "{md}");
        assert!(
            md.contains("Pine Crack → Pine Crack Direct `c1` in west"),
            "{md}"
        );
        assert!(md.contains("## Moved climbs (1)"), "{md}");
        assert!(md.contains("Pine Crack Direct `c1`: east → west"), "{md}");
        assert!(md.contains("Pine Crack Direct `c1`: 5.7 → 5.8"), "{md}");
        assert!(!md.contains("Removed"), "{md}");
    }

    #[test]
    fn reports_renamed_areas() {
        let new = tree(|a| a[1].area_name = "East Bluff".to_owned());
        let d = diff(&base(), &new);
        assert_eq!(d.renamed_areas.len(), 1);
        assert_eq!(d.renamed_areas[0].new_name, "East Bluff");
        assert_eq!(d.renamed_climbs, []);
        // Unchanged climbs in a renamed area are not reported.
        assert_eq!(d.moved_climbs, []);
    }

    #[test]
    fn lists_are_sorted_by_area_then_name() {
        let new = tree(|a| {
            a[1].climbs.clear();
            a[2].climbs.clear();
        });
        let d = diff(&base(), &new);
        // east: "Climb c2" < "Pine Crack"; then west.
        assert_eq!(
            uuids(d.removed_climbs.iter().map(|r| &r.item)),
            ["c2", "c1", "c3"]
        );
    }

    #[test]
    fn markdown_warns_about_different_roots() {
        let mut other = base();
        other.root_uuid = "elsewhere".to_owned();
        let d = diff(&base(), &other);
        assert!(d.to_markdown().contains("different roots"));
    }

    #[test]
    fn rejects_a_database_without_pack_tables() {
        let empty = Connection::open_in_memory().unwrap();
        let err = diff_connections(&empty, &db(&base())).unwrap_err();
        assert!(
            matches!(err, DiffError::NotAPack { table: "area", .. }),
            "{err}"
        );
    }

    #[test]
    fn packs_without_pack_meta_still_diff() {
        // Hand-made or very old packs: only the area and climb tables.
        let old = db(&base());
        old.execute_batch("DROP TABLE pack_meta").unwrap();
        let d = diff_connections(&old, &db(&base())).unwrap();
        assert_eq!(d.old.schema_version, None);
        assert!(d.is_empty());
        assert!(d.to_markdown().contains("schema unknown"));
    }

    #[test]
    fn diff_files_reports_a_missing_file() {
        let err = diff_files(Path::new("nope/old.db"), Path::new("nope/new.db")).unwrap_err();
        assert_eq!(err.to_string(), "nope/old.db: no such file");
    }

    #[test]
    fn diff_files_does_not_modify_either_pack() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.db"), dir.path().join("b.db"));
        packdb::write(&a, &base()).unwrap();
        packdb::write(&b, &tree(|a| a[2].climbs.clear())).unwrap();
        let before = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let d = diff_files(&a, &b).unwrap();
        assert_eq!(uuids(d.removed_climbs.iter().map(|r| &r.item)), ["c3"]);
        assert_eq!(
            (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()),
            before
        );
    }

    #[test]
    fn json_has_stable_field_names() {
        let new = tree(|a| a[2].climbs.clear());
        let v = serde_json::to_value(diff(&base(), &new)).unwrap();
        assert_eq!(v["old"]["climbs"], 3);
        assert_eq!(v["new"]["climbs"], 2);
        assert_eq!(v["removed_climbs"][0]["uuid"], "c3");
        assert_eq!(v["removed_climbs"][0]["parent_name"], "west");
        assert_eq!(
            v["removed_climbs"][0]["likely_replaced_by"],
            serde_json::json!([])
        );
        for key in [
            "added_climbs",
            "renamed_climbs",
            "moved_climbs",
            "regraded_climbs",
            "removed_areas",
            "added_areas",
            "renamed_areas",
            "moved_areas",
        ] {
            assert!(v[key].is_array(), "{key}");
        }
    }

    #[test]
    fn normalize_ignores_case_spaces_and_punctuation() {
        assert_eq!(normalize("The Pine-Crack!"), normalize("the pine crack"));
        assert_ne!(normalize("Pine Crack"), normalize("Pine Crack 2"));
    }
}
