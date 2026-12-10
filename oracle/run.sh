#!/usr/bin/env bash
# Differential oracle: generate fixtures with pinned GDAL/libtiff (rasterio wheel) + tifffile,
# then compare cog-header against them. Requires `uv` and network (first run only).
set -euo pipefail
cd "$(dirname "$0")/.."
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
uv run --no-project --python 3.12 \
  --with rasterio==1.5.2 --with tifffile==2026.11.26 --with numpy==2.5.5 \
  python oracle/gen_oracle.py "$out"
COG_ORACLE_DIR="$out" cargo test --test oracle -- --nocapture
