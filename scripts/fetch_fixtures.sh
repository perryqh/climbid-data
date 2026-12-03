#!/usr/bin/env bash
# Fetch (or refresh) the Devils Lake test fixtures under fixtures/.
#
# Checked in (small, refreshed rarely):
#   fixtures/openbeta/devils_lake.json   OpenBeta area tree snapshot (CC0)
#   fixtures/dem/devils_lake.tif         USGS 3DEP elevation clip (public domain)
#   fixtures/osm/devils_lake.osm.pbf     OSM clip of the bbox (ODbL)
#
# Cached, not checked in:
#   fixtures/cache/devils_lake.osm            raw Overpass XML for the clip
#   fixtures/cache/wisconsin-latest.osm.pbf   Geofabrik state extract (~300 MB),
#                                             only fetched by the `state` target
#
# Usage: scripts/fetch_fixtures.sh [openbeta|dem|osm|state ...]
#        (default: openbeta dem osm)
#
# The bbox and root below must match areas/devils_lake.toml.
set -euo pipefail

ROOT_UUID="bf4481e8-d698-5b5f-a46d-81f807c26d7d"
SOUTH=43.385 WEST=-89.765 NORTH=43.440 EAST=-89.655

# About 8 m x 11 m pixels over the bbox. 3DEP's native 1/3 arc-second
# product is ~10 m, so this is close to full resolution.
DEM_WIDTH=1100 DEM_HEIGHT=550

OVERPASS_URL="https://overpass-api.de/api/interpreter"
GEOFABRIK_URL="https://download.geofabrik.de/north-america/us/wisconsin-latest.osm.pbf"
DEM_URL="https://elevation.nationalmap.gov/arcgis/rest/services/3DEPElevation/ImageServer/exportImage"

cd "$(dirname "$0")/.."
mkdir -p fixtures/openbeta fixtures/dem fixtures/osm fixtures/cache

fetch_openbeta() {
  echo "==> OpenBeta snapshot"
  python3 scripts/snapshot_openbeta.py "$ROOT_UUID" fixtures/openbeta/devils_lake.json
}

fetch_dem() {
  echo "==> USGS 3DEP elevation clip"
  local out=fixtures/dem/devils_lake.tif
  curl --fail --silent --show-error --get "$DEM_URL" \
    --data-urlencode "bbox=$WEST,$SOUTH,$EAST,$NORTH" \
    --data-urlencode "bboxSR=4326" \
    --data-urlencode "imageSR=4326" \
    --data-urlencode "size=$DEM_WIDTH,$DEM_HEIGHT" \
    --data-urlencode "format=tiff" \
    --data-urlencode "pixelType=F32" \
    --data-urlencode "interpolation=RSP_BilinearInterpolation" \
    --data-urlencode "compression=LZW" \
    --data-urlencode "f=image" \
    -o "$out.tmp"
  # The service returns a JSON error body with HTTP 200 on bad requests.
  if ! head -c 4 "$out.tmp" | grep -q $'^II\x2a\x00'; then
    echo "error: DEM response is not a little-endian TIFF:" >&2
    head -c 500 "$out.tmp" >&2
    rm -f "$out.tmp"
    exit 1
  fi
  mv "$out.tmp" "$out"
  echo "wrote $out ($(wc -c <"$out" | tr -d ' ') bytes)"
}

fetch_osm() {
  echo "==> OSM clip (Overpass API)"
  local xml=fixtures/cache/devils_lake.osm
  # Everything touching the bbox, plus the full node list of every way and
  # the members of every relation, so trails crossing the bbox edge stay
  # whole (the same result as osmium's complete_ways strategy).
  local query="[out:xml][timeout:180];
(
  node($SOUTH,$WEST,$NORTH,$EAST);
  way($SOUTH,$WEST,$NORTH,$EAST);
  relation($SOUTH,$WEST,$NORTH,$EAST);
);
(._; >;);
out meta;"
  # Overpass answers 406 to curl's default User-Agent.
  curl --fail --silent --show-error -A "climbid-data-fixtures/0.1" \
    --data-urlencode "data=$query" -o "$xml" "$OVERPASS_URL"
  if ! command -v osmium >/dev/null; then
    echo "error: osmium not found; install it (brew install osmium-tool) to convert $xml to PBF" >&2
    exit 1
  fi
  osmium sort --overwrite -o fixtures/osm/devils_lake.osm.pbf "$xml"
  echo "wrote fixtures/osm/devils_lake.osm.pbf ($(wc -c <fixtures/osm/devils_lake.osm.pbf | tr -d ' ') bytes)"
}

fetch_state() {
  echo "==> Geofabrik Wisconsin extract (for benchmarks, not tests)"
  local state=fixtures/cache/wisconsin-latest.osm.pbf
  # -z: only re-download when Geofabrik has a newer file.
  if [[ -f "$state" ]]; then
    curl --fail --location --show-error -z "$state" -o "$state" "$GEOFABRIK_URL"
  else
    curl --fail --location --show-error -o "$state" "$GEOFABRIK_URL"
  fi
}

targets=("$@")
[[ ${#targets[@]} -eq 0 ]] && targets=(openbeta dem osm)
for t in "${targets[@]}"; do
  case "$t" in
    openbeta) fetch_openbeta ;;
    dem) fetch_dem ;;
    osm) fetch_osm ;;
    state) fetch_state ;;
    *) echo "unknown target: $t" >&2; exit 2 ;;
  esac
done
