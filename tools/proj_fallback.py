#!/usr/bin/env python3
"""PROJ fallback channel for gis-kernel (design summary §5.3).

The kernel talks to this process (via the GIS_KERNEL_PROJ_FALLBACK env
var) only for CRS codes the conformance set (design summary §5) has NOT verified. pyproj
is the PROJ binding, so this is the "proj binding" downgrade channel in
oracle form; the kernel records `fallback-proj` in the evidence envelope
whenever this channel carries a transform.

Protocol (persistent worker): newline-delimited JSON over
stdio. One request object per line:
  {"src": 4326, "dst": 32611, "points": [[x, y], ...]}
-> one response object per line, flushed immediately:
  {"points": [[x, y] | null, ...]}   (null = transform failed; the
  kernel turns it into NaN, never a guessed coordinate).
The process serves requests until stdin reaches EOF, so a one-shot
caller (one line, then close) still works unchanged. Transformers are
cached per (src, dst) pair for the life of the process.
"""
import json
import sys

from pyproj import Transformer

_cache = {}


def transformer(src, dst):
    key = (src, dst)
    t = _cache.get(key)
    if t is None:
        t = Transformer.from_crs(src, dst, always_xy=True)
        _cache[key] = t
    return t


def handle(req):
    t = transformer(req["src"], req["dst"])
    out = []
    for x, y in req["points"]:
        try:
            a, b = t.transform(x, y)
            out.append([a, b])
        except Exception:
            out.append(None)
    return {"points": out}


def main() -> int:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            resp = handle(json.loads(line))
        except Exception as e:  # keep the worker alive; report per-request
            resp = {"error": str(e)}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    return 0


if __name__ == "__main__":
    sys.exit(main())
