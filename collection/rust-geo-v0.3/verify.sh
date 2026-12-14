#!/usr/bin/env bash
set -u
cd -- "$(dirname -- "$0")"
status=0
for dir in qgis arcgis envi gee; do
  printf '\n=== %s ===\n' "$dir"
  if ! cargo test --locked --manifest-path "$dir/Cargo.toml"; then
    status=1
  fi
done
exit "$status"
