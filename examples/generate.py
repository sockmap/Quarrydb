import csv
import json
import random
from datetime import date, timedelta
from pathlib import Path

FOLDER = Path(__file__).parent / "data"
SITES = [
    (1, "North Bench", "granite", 412.5, True),
    (2, "Heron Pit", "limestone", 88.0, True),
    (3, "Old Kiln", "limestone", 61.25, False),
    (4, "Blackwall", "basalt", 230.0, True),
    (5, "Cutler Ridge", "slate", None, True),
    (6, "Dune Face", "sandstone", 19.75, True),
]


def write_csv(name, header, rows):
    with open(FOLDER / name, "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(header)
        writer.writerows(rows)


def shipments(source):
    start = date(2025, 1, 1)
    for number in range(1, 1201):
        site = source.choice(SITES)
        day = start + timedelta(days=source.randrange(365))
        tonnes = round(source.uniform(4, 38) * 4) / 4
        price = "" if source.random() < 0.06 else round(tonnes * source.uniform(11, 46), 2)
        grade = source.choice(["A", "A", "B", "C", ""])
        yield number, site[0], day.isoformat(), tonnes, price, grade


def inspections(source):
    for number in range(1, 241):
        site = source.choice(SITES)
        entry = {
            "id": number,
            "site_id": site[0],
            "date": (date(2025, 1, 1) + timedelta(days=source.randrange(365))).isoformat(),
            "passed": source.random() > 0.18,
            "readings": {"dust": round(source.uniform(0.2, 3.9), 2), "noise": source.randrange(58, 97)},
        }
        if not entry["passed"]:
            entry["notes"] = source.choice(["loose guard rail", "dust above limit", "missing signage"])
        yield entry


def main():
    source = random.Random(41500)
    FOLDER.mkdir(exist_ok=True)
    write_csv("sites.csv", ["id", "name", "stone", "depth_m", "active"], SITES)
    write_csv(
        "shipments.csv",
        ["id", "site_id", "shipped_on", "tonnes", "price", "grade"],
        shipments(source),
    )
    with open(FOLDER / "inspections.jsonl", "w", newline="\n", encoding="utf-8") as handle:
        for entry in inspections(source):
            handle.write(json.dumps(entry) + "\n")


if __name__ == "__main__":
    main()
