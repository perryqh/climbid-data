#!/usr/bin/env bash
# Tests scripts/publish_pack.sh against a fake `gh` that records its calls.
#
#   scripts/test_publish_pack.sh [climbid-data binary]
#
# Builds real packs from the checked-in snapshot, so pass a built binary
# (default: target/debug/climbid-data).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/scripts/publish_pack.sh"
bin="$(cd "$(dirname "${1:-$root/target/debug/climbid-data}")" && pwd)/$(basename "${1:-climbid-data}")"
[ -x "$bin" ] || { echo "error: $bin is not a built climbid-data binary" >&2; exit 1; }
failures=0
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

ok() { echo "ok    $1"; }
fail() { echo "FAIL  $1"; failures=$((failures + 1)); }
check() { # check <description> <command...>
  local what=$1; shift
  if "$@"; then ok "$what"; else fail "$what"; fi
}

# Two packs: "full" from the fixture snapshot, and "minus" from the same
# snapshot with one climb deleted.
snap="$root/fixtures/openbeta/devils_lake.json"
jq '.areas |= (to_entries
      | (map(.value.climbs | length > 0) | index(true)) as $i
      | .[$i].value.climbs |= .[1:]
      | from_entries)' "$snap" > "$tmp/minus.json"
build() { # build <snapshot> <out-dir>
  "$bin" build "$root/areas/devils_lake.toml" --snapshot "$1" --out-dir "$2" \
    --cache-dir "$tmp/cache" >/dev/null 2>&1
}
build "$snap" "$tmp/full"
build "$tmp/minus.json" "$tmp/minus"

# Fake gh. FAKE_PREV is the directory holding the "latest release" assets
# (empty: no earlier release); FAKE_EXISTING is a tag that already exists.
mkdir "$tmp/bin"
cat > "$tmp/bin/gh" <<'FAKE'
#!/usr/bin/env bash
echo "gh $*" >> "$GH_LOG"
case "$1 $2" in
  "release list") [ -n "${FAKE_PREV:-}" ] && echo "devils_lake-2026-11-30-0123abcd"; exit 0 ;;
  "release download")
    shift 2; while [ $# -gt 0 ]; do
      case $1 in --dir) cp "$FAKE_PREV"/pack.db "$2"/; shift 2 ;; *) shift ;; esac
    done ;;
  "release view") [ "$3" = "${FAKE_EXISTING:-}" ] ;;
  "release create")
    shift 2; while [ $# -gt 0 ]; do
      case $1 in --notes-file) cp "$2" "$GH_LOG.notes"; shift 2 ;; *) shift ;; esac
    done ;;
  *) echo "fake gh: unexpected $*" >&2; exit 1 ;;
esac
FAKE
chmod +x "$tmp/bin/gh"

# run <name> <pack-dir> <prev-dir or ""> [args...]: sets $out, $status, $log.
run() {
  local name=$1 dir=$2 prev=$3; shift 3
  log="$tmp/$name.log"; : > "$log"
  set +e
  out=$(cd "$root" && GH="$tmp/bin/gh" GH_LOG="$log" CLIMBID_DATA="$bin" \
    FAKE_PREV="$prev" FAKE_EXISTING="${FAKE_EXISTING:-}" PUBLISH_DATE=2026-12-07 \
    GITHUB_SHA=abc123 GITHUB_STEP_SUMMARY="$tmp/$name.summary" \
    bash "$script" "$dir" "$@" 2>&1)
  status=$?
  set -e
}
created() { grep -q '^gh release create' "$log"; }
not_created() { ! created; }
log_has() { grep -qF -- "$1" "$log"; }
notes_have() { grep -qF -- "$1" "$log.notes"; }
out_has() { grep -qF -- "$1" <<<"$out"; }

sha_full=$(jq -r '.files[0].sha256' "$tmp/full/manifest.json")
tag_full="devils_lake-2026-12-07-${sha_full:0:8}"

# 1. First release: no earlier one to diff against.
run first "$tmp/full" "" --snapshot "$snap"
check "first: exits 0" [ "$status" = 0 ]
check "first: creates the release with the dated, hashed tag" log_has "gh release create $tag_full "
check "first: uploads pack.db and manifest.json" log_has "$tmp/full/pack.db $tmp/full/manifest.json"
check "first: uploads the snapshot" log_has "openbeta-snapshot.json"
check "first: no diff.json without an earlier release" bash -c "! grep -q diff.json '$log'"
check "first: tags the workflow's commit" log_has "--target abc123"
check "first: titles it by name and date" log_has "--title Devils Lake 2026-12-07"
check "first: notes say it's the first" notes_have "First published Devils Lake pack."
check "first: notes give the counts" notes_have "Devils Lake pack, schema 3: 529 areas, 2642 climbs."
check "first: notes give the sha256" notes_have "$sha_full"
check "first: writes the step summary" grep -qF "Published \`$tag_full\`" "$tmp/first.summary"

# 2. Unchanged since the last release: nothing published.
run unchanged "$tmp/full" "$tmp/full"
check "unchanged: exits 0" [ "$status" = 0 ]
check "unchanged: says so" out_has "unchanged since devils_lake-2026-11-30-0123abcd"
check "unchanged: does not create a release" not_created

# 3. --force publishes anyway, with an empty diff.
run forced "$tmp/full" "$tmp/full" --force
check "forced: creates the release" created
check "forced: notes say nothing changed" notes_have "No areas or climbs changed."

# 4. A climb disappeared: published, with the removal called out.
run removed "$tmp/minus" "$tmp/full"
check "removed: exits 0" [ "$status" = 0 ]
check "removed: creates the release" created
check "removed: uploads diff.json" log_has "diff.json"
check "removed: notes warn about removed ids" notes_have "**Ids removed since devils_lake-2026-11-30-0123abcd: 1 climbs, 0 areas.**"
check "removed: notes list the removed climb" notes_have "## Removed climbs (1)"
cp "$log.notes" "$tmp/removed-notes.md"
check "removed: notes head the diff with the previous tag" notes_have "## Changes since devils_lake-2026-11-30-0123abcd"

# 5. A climb appeared: published, no removal warning.
run added "$tmp/full" "$tmp/minus"
check "added: creates the release" created
check "added: notes list the added climb" notes_have "## Added climbs (1)"
check "added: no removal warning" bash -c "! grep -q 'Ids removed' '$log.notes'"

# 6. The tag already exists (re-run on the same day): nothing published.
FAKE_EXISTING=$tag_full run exists "$tmp/full" ""
check "exists: exits 0" [ "$status" = 0 ]
check "exists: says so" out_has "release $tag_full already exists"
check "exists: does not create a release" not_created

# 7. pack.db doesn't match its manifest: refuse.
cp -R "$tmp/full" "$tmp/corrupt"
printf 'x' >> "$tmp/corrupt/pack.db"
run corrupt "$tmp/corrupt" ""
check "corrupt: fails" [ "$status" != 0 ]
check "corrupt: explains the checksum mismatch" out_has "but manifest.json says $sha_full"
check "corrupt: does not create a release" not_created

# 8. Usage errors.
run nodir "" ""
check "no pack dir: usage error" [ "$status" = 64 ]
run missing "$tmp/nope" ""
check "missing pack dir: fails" [ "$status" = 1 ]
check "missing pack dir: names the file" out_has "$tmp/nope/manifest.json not found"

if [ "$failures" -gt 0 ]; then
  echo "$failures failed"
  exit 1
fi
echo "all passed"
[ -z "${SHOW_NOTES:-}" ] || cat "$tmp/removed-notes.md"
