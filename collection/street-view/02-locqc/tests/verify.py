"""Optional independent end-to-end numeric oracle. Standard library only."""
import csv
import json
import math
from pathlib import Path
import random
import subprocess
import sys
from tempfile import TemporaryDirectory

exe = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/geo-loc-qc").resolve()
rng = random.Random(49107)


def check(n):
    records = []
    for i in range(n + 2):
        # Controls have deliberately large residuals. Their values must never
        # enter the held-out distribution or alter the gate.
        role = "control" if i < 2 else "check"
        base = (i * 2.125, i * 3.25, i * -1.75)
        d = (2000, -2000, 3000) if i < 2 else tuple(rng.uniform(-4, 4) for _ in range(3))
        estimate = tuple(x + s for x, s in zip(base, d))
        records.append((f'点,{i}"\\', role, *base, *estimate))
    expected = {r[0]: tuple(a - b for a, b in zip(r[5:8], r[2:5])) for r in records}
    checks = [expected[r[0]] for r in records if r[1] == "check"]
    rng.shuffle(records)
    with TemporaryDirectory(dir=".") as tmp:
        path = Path(tmp) / "measurements.csv"
        with path.open("w", newline="", encoding="utf-8-sig") as stream:
            writer = csv.writer(stream)
            writer.writerow("id role ref_x ref_y ref_z est_x est_y est_z".split())
            writer.writerows(records)
        result = subprocess.run(
            [str(exe), str(path), "--frame", "LOCAL_SITE_A", "--units", "m",
             "--max-h-p95", "6", "--max-v-p95", "4", "--min-check", "1"],
            capture_output=True, text=True,
        )
    assert result.returncode == (1 if n == 0 else 0), result.stderr
    report = json.loads(result.stdout)
    assert report["counts"] == {"total": n + 2, "control": 2, "check": n}
    assert report["denominator"] == n
    assert report["gate"]["passed"] == bool(n)
    assert report["gate"]["exit_code"] == result.returncode
    assert len(report["rows"]) == n + 2
    for row in report["rows"]:
        assert row["included"] == (row["role"] == "check")
        assert (row["dx_m"], row["dy_m"], row["dz_m"]) == expected[row["id"]]
    if n == 0:
        assert report["metrics"] is None
        return
    rank = math.ceil(95 * n / 100)
    assert report["metrics"]["p95_rank"] == rank
    for key, values in (
        ("horizontal_m", [math.dist((x,y), (0,0)) for x,y,z in checks]),
        ("vertical_abs_m", [abs(z) for x,y,z in checks]),
    ):
        metrics = report["metrics"][key]
        for stat, expected_value in (
            ("mean", math.fsum(values) / n),
            ("rmse", math.sqrt(math.fsum(v * v for v in values) / n)),
            ("p95", sorted(values)[rank - 1]),
            ("max", max(values)),
        ):
            assert math.isclose(metrics[stat], expected_value, rel_tol=1e-12, abs_tol=1e-13), (n,key,stat,metrics[stat],expected_value)
    assert math.isclose(report["metrics"]["vertical_bias_m"], math.fsum(z for _,_,z in checks) / n, rel_tol=1e-12, abs_tol=1e-13)


for count in [0, 1, 2, 3, 19, 20, 21, 99, 100, 101, 1001]:
    check(count)
print("PASS: 11 check-set sizes, 0..1001; independent numeric reference, role exclusion, gate and per-row residuals")
