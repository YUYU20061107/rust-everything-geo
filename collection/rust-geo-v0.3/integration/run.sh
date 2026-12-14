#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
python=${GDAL_PYTHON:-python3}
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
"$python" integration/cross_fixture.py "$tmp"
for selection in B04:red B08:nir; do
  band=${selection%:*}
  name=${selection#*:}
  cargo run --quiet --locked --manifest-path gee/Cargo.toml -- "$tmp/items.json" "$tmp/$name.tif" \
    --start 2025-01-01 --end 2025-02-01 --bbox 113,22,114,23 --band "$band"
done
gdalbuildvrt -q -separate "$tmp/stack.vrt" "$tmp/red.tif" "$tmp/nir.tif"
gdal_translate -q "$tmp/stack.vrt" "$tmp/stack.tif"
cargo run --quiet --locked --manifest-path envi/Cargo.toml -- "$tmp/stack.tif" "$tmp/classes.tif" --k 2
"$python" integration/cross_check.py "$tmp"
