"""Independent exhaustive haversine comparison. No third-party modules."""
import csv
import itertools
import math
from pathlib import Path
import random
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve()
rng = random.Random(312)
rows = []
for lat, lon in [(0, 179.99999), (48, -80), (89.9999, 0), (-89.9999, 110), (0, 0)]:
    for _ in range(36):
        dx = rng.uniform(-0.00009, 0.00009)
        dy = rng.uniform(-180, 180) if abs(lat) > 89 else rng.uniform(-0.0002, 0.0002)
        rows.append((rng.randint(2000, 2005), f"v{len(rows)}", lat + dx,
                     (lon + dy + 180) % 360 - 180, rng.choice([None, 1, 359, 10, 345, 27])))
for _ in range(40):
    rows.append((rng.randint(2000, 2005), f"v{len(rows)}", rng.uniform(-89, 89),
                 rng.uniform(-180, 180), rng.randint(0, 359)))

def brute(a, b):
    la, lb = map(math.radians, [a[2], b[2]])
    dl = math.radians(b[3] - a[3])
    h = math.sin((la - lb)/2)**2 + math.cos(la)*math.cos(lb)*math.sin(dl/2)**2
    dist = 2 * 6371008.8 * math.asin(math.sqrt(min(h, 1)))
    angle = None if a[4] is None or b[4] is None else abs((a[4]-b[4]+180)%360-180)
    return (a[1], b[1]), dist, angle

pairs = [brute(a, b) for a, b in itertools.combinations(sorted(rows), 2) if a[0] != b[0]]
runs = hits = 0
with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as tmp:
    path = Path(tmp) / 'views.csv'
    with path.open('w', newline='', encoding='utf-8') as out:
        writer = csv.writer(out)
        writer.writerow(['year', 'id', 'lat', 'lon', 'heading'])
        writer.writerows(rows)
    for r, policy in itertools.product([0.1, 2, 12, 35, 3_000_000], ['none', 'reject', 'allow']):
        args = [binary, path, '--radius', str(r)]
        if policy != 'none':
            args.extend(['--max-heading', '15', '--missing-heading', policy])
        text = subprocess.check_output(args, text=True)
        actual = list(csv.DictReader(text.splitlines()))
        expected = [(key, d, h) for key, d, h in pairs if d <= r and
                    (policy == 'none' or (policy == 'allow' if h is None else h <= 15))]
        assert len(actual) == len(expected), (r, policy, len(actual), len(expected))
        for row, (key, d, h) in zip(actual, expected):
            assert (row['id_a'], row['id_b']) == key
            assert abs(float(row['distance_m']) - d) < 1e-6
            assert row['heading_delta_deg'] == ('' if h is None else str(h))
        runs += 1
        hits += len(actual)
print(f"PASS: {len(rows)} views, {len(pairs)} cross-year pairs checked per run, {runs} configurations, {hits} candidate rows")
