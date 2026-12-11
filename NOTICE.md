# NOTICE

`gis-kernel` is licensed under the Apache License, Version 2.0 (see
`LICENSE`).

## Relationship to RustGIS

This repository is **not a fork of RustGIS**. No RustGIS source code is
copied, vendored or modified here. The kernel is an original, thin
agent-facing layer that consumes three RustGIS crates as pinned
library dependencies (Cargo git dependencies, revision-locked in
`Cargo.toml` / `Cargo.lock`):

| Dependency | Source | Pinned version | License |
|---|---|---|---|
| `rustgis-data` | [opengeos/RustGIS](https://github.com/opengeos/RustGIS), `crates/data` | v0.10.0, git rev `1e7213595cb993e40c64e98c6fbc12828101c06b` | Apache-2.0 |
| `rustgis-analysis` | [opengeos/RustGIS](https://github.com/opengeos/RustGIS), `crates/analysis` | v0.10.0, git rev `1e7213595cb993e40c64e98c6fbc12828101c06b` | Apache-2.0 |
| `rustgis-geom` | [opengeos/RustGIS](https://github.com/opengeos/RustGIS), `crates/geom` | v0.10.0, git rev `1e7213595cb993e40c64e98c6fbc12828101c06b` | Apache-2.0 |
| `terrio-crs` | crates.io | 0.3.2 | per its crates.io listing (permissive; see RustGIS's dependency licence gate below) |

What is reused, concretely:

- `rustgis-data`: native pure-Rust readers/writers (GeoTIFF/COG,
  GeoPackage, FlatGeobuf, GeoParquet, Shapefile) with its ReadReport
  and LossCode mechanism, which this kernel's evidence envelopes
  surface unchanged.
- `rustgis-analysis`: the `buffer` / `clip` / `intersect` /
  `spatialJoin` ToolSpec bodies and `zonal_statistics`, called through
  the upstream public `run` entry behind this repo's adapter
  (`src/ops.rs`, `src/raster.rs`).
- `rustgis-geom` and the GeoRust `geo` ecosystem arrive transitively;
  boolean operations run on `i_overlay` 9.2.1 as locked upstream.
- The plan → review → one-shot-permit policy flow (design summary
  §7.1) is adapted from the RustGIS policy model.

## Upstream attribution obligations

RustGIS is Apache-2.0 and ships a `THIRD-PARTY-LICENSES.txt` with its
releases, generated from its `Cargo.lock`; its CI admits only
permissive licences (MIT / Apache-2.0 / BSD / ISC / CC0 class) via
`cargo deny`. When redistributing binaries built from this
repository, include:

1. this repo's `LICENSE` and this `NOTICE.md`;
2. the licence texts of the RustGIS crates and of the transitive
   dependency closure — the authoritative list for the upstream part
   is RustGIS's own `THIRD-PARTY-LICENSES.txt` and `ATTRIBUTION.md`
   at the pinned revision
   ([opengeos/RustGIS@1e72135](https://github.com/opengeos/RustGIS/tree/1e7213595cb993e40c64e98c6fbc12828101c06b)).

## Purity note

The Zstandard decoder inside `rustgis-data` is C code compiled via
clang, and `libsqlite3-sys` / `zstd-sys` are statically linked
through the closure. The kernel binary dynamically links no GDAL
(verified with `ldd`: only the system C runtime). Do not describe
builds of this project as "100% pure Rust" without that caveat.

## Other components

- The CRS conformance programme (`conformance/`) compares against
  PROJ (via pyproj) and GDAL (via rasterio) as *references*; neither
  is linked into or distributed with the kernel. EPSG data is used
  under the EPSG Terms of Use via PROJ/pyproj.
- `tools/proj_fallback.py` is an original reference implementation in
  this repo (Apache-2.0, same licence) that talks to PROJ through
  pyproj at runtime; pyproj/PROJ are not distributed with this repo.
- Test oracles (Shapely/GEOS, NumPy) are development-time references
  only and are not part of the shipped binary.
