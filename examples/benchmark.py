import csv
import random
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).parent.parent
FOLDER = ROOT / "bench-data"
ROWS = 1_000_000
QUERIES = {
    "count rows": "SELECT count(*) FROM loads",
    "filter one column": "SELECT count(*) FROM loads WHERE tonnes > 30",
    "group and sum": "SELECT grade, count(*), sum(price) FROM loads GROUP BY grade ORDER BY grade",
    "join and group": (
        "SELECT p.region, sum(l.tonnes) FROM loads l JOIN pits p ON p.id = l.pit_id "
        "WHERE l.price > 500 GROUP BY p.region ORDER BY 1"
    ),
    "top 10": "SELECT id, price FROM loads ORDER BY price DESC, id LIMIT 10",
}


def generate():
    FOLDER.mkdir(exist_ok=True)
    source = random.Random(1)
    with open(FOLDER / "pits.csv", "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(["id", "region"])
        writer.writerows((number, f"region {number % 12}") for number in range(5_000))
    with open(FOLDER / "loads.csv", "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(["id", "pit_id", "tonnes", "price", "grade", "note"])
        writer.writerows(
            (
                number,
                source.randrange(5_000),
                source.randrange(160) / 4,
                source.randrange(200_000) / 100,
                source.choice("ABCDE"),
                f"load number {number}",
            )
            for number in range(ROWS)
        )


def fastest(binary, sql):
    times = []
    for _ in range(5):
        started = time.perf_counter()
        subprocess.run(
            [binary, "query", sql, "--data", FOLDER, "--format", "csv"],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        times.append(time.perf_counter() - started)
    return min(times)


def main():
    name = "quarry.exe" if sys.platform == "win32" else "quarry"
    binary = ROOT / "target" / "release" / name
    if not (FOLDER / "loads.csv").exists():
        generate()
    size = (FOLDER / "loads.csv").stat().st_size / 1_000_000
    sys.stdout.write(f"{ROWS:,} rows, {size:.1f} MB\n")
    for label, sql in QUERIES.items():
        sys.stdout.write(f"{label:<20}{fastest(binary, sql) * 1000:8.0f} ms\n")


if __name__ == "__main__":
    main()
