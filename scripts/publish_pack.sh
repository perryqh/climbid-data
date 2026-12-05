#!/usr/bin/env bash
# Publishes a built pack as a GitHub release, unless pack.db is unchanged
# since the last release for the same pack.
#
#   scripts/publish_pack.sh <pack-dir> [--snapshot FILE] [--force]
#
# <pack-dir> is what `climbid-data build` wrote (pack.db, manifest.json).
# Releases are tagged <pack_id>-<YYYY-MM-DD>-<first 8 of pack.db's sha256>,
# so the newest release whose tag starts with "<pack_id>-" is the current
# pack. Each release carries pack.db, manifest.json, the OpenBeta snapshot it
# was built from (if --snapshot is given, so the build can be reproduced) and,
# when there was an earlier release, diff.json from `climbid-data diff`. The
# release notes are that diff as Markdown. Releases are never deleted, so
# every published pack stays downloadable.
#
# Environment:
#   CLIMBID_DATA   climbid-data binary (default: target/release/climbid-data)
#   GH             gh binary (default: gh); needs GH_TOKEN with contents: write
#   PUBLISH_DATE   date for the tag, YYYY-MM-DD (default: today, UTC)
#   GITHUB_SHA     commit the release tag points at (default: gh's default)
set -euo pipefail

usage() {
  echo "usage: $0 <pack-dir> [--snapshot FILE] [--force]" >&2
  exit 64
}

pack_dir=""
snapshot=""
force=false
while [ $# -gt 0 ]; do
  case $1 in
    --snapshot) [ $# -ge 2 ] || usage; snapshot=$2; shift 2 ;;
    --force) force=true; shift ;;
    -*) usage ;;
    *) [ -z "$pack_dir" ] || usage; pack_dir=$1; shift ;;
  esac
done
[ -n "$pack_dir" ] || usage

bin=${CLIMBID_DATA:-target/release/climbid-data}
gh=${GH:-gh}
manifest="$pack_dir/manifest.json"
db="$pack_dir/pack.db"
for f in "$manifest" "$db" ${snapshot:+"$snapshot"}; do
  [ -f "$f" ] || { echo "error: $f not found" >&2; exit 1; }
done

pack_id=$(jq -er '.pack_id' "$manifest")
name=$(jq -er '.name' "$manifest")
schema=$(jq -er '.schema_version' "$manifest")
sha=$(jq -er '.files[] | select(.path == "pack.db") | .sha256' "$manifest")
actual=$(shasum -a 256 "$db" | cut -d' ' -f1)
if [ "$sha" != "$actual" ]; then
  echo "error: $db sha256 is $actual but manifest.json says $sha" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Newest release for this pack (gh lists newest first).
prev_tag=$("$gh" release list --limit 100 --json tagName \
  --jq "[.[] | select(.tagName | startswith(\"$pack_id-\"))][0].tagName // empty")

notes="$work/notes.md"
assets=("$db" "$manifest")
{
  echo "$name pack, schema $schema: $(jq -r '.stats.areas' "$manifest") areas, $(jq -r '.stats.climbs' "$manifest") climbs."
  echo
  echo "pack.db sha256: \`$sha\`"
  echo
} > "$notes"

if [ -n "$prev_tag" ]; then
  mkdir "$work/prev"
  "$gh" release download "$prev_tag" --pattern pack.db --dir "$work/prev"
  prev_sha=$(shasum -a 256 "$work/prev/pack.db" | cut -d' ' -f1)
  if [ "$prev_sha" = "$sha" ] && [ "$force" != true ]; then
    echo "pack.db unchanged since $prev_tag; nothing to publish"
    exit 0
  fi
  "$bin" diff "$work/prev/pack.db" "$db" --json > "$work/diff.json"
  assets+=("$work/diff.json")
  climbs_gone=$(jq '.removed_climbs | length' "$work/diff.json")
  areas_gone=$(jq '.removed_areas | length' "$work/diff.json")
  if [ $((climbs_gone + areas_gone)) -gt 0 ]; then
    echo "**Ids removed since $prev_tag: $climbs_gone climbs, $areas_gone areas.** Anything that refers to them needs remapping before this pack replaces that one (see \"likely replaced by\" below)."
    echo
  fi >> "$notes"
  echo "## Changes since $prev_tag" >> "$notes"
  echo >> "$notes"
  "$bin" diff "$work/prev/pack.db" "$db" >> "$notes"
else
  echo "First published $name pack." >> "$notes"
fi

if [ -n "$snapshot" ]; then
  cp "$snapshot" "$work/openbeta-snapshot.json"
  assets+=("$work/openbeta-snapshot.json")
fi

date=${PUBLISH_DATE:-$(date -u +%Y-%m-%d)}
tag="$pack_id-$date-${sha:0:8}"
if "$gh" release view "$tag" >/dev/null 2>&1; then
  echo "release $tag already exists; nothing to publish"
  exit 0
fi

"$gh" release create "$tag" "${assets[@]}" \
  --title "$name $date" \
  --notes-file "$notes" \
  ${GITHUB_SHA:+--target "$GITHUB_SHA"}
echo "published $tag"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  { echo "Published \`$tag\`"; echo; cat "$notes"; } >> "$GITHUB_STEP_SUMMARY"
fi
