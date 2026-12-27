#!/usr/bin/env python3
"""Keep the best benchmark score of every feature and show it in the README.

usage: update-feature-scores.py <scores.json>...

Each argument is the `scores.json` of one benchmark run (one language). The
script merges it into `docs/benchmark-scores.json`, which keeps the highest
percentage ever seen for each language and request, then rewrites the
feature table of `README.md` between the two benchmark markers.

A score counts only when the run asked at least MIN_ASKED questions of that
request, so one lucky answer does not show 100%.
"""

import json
import re
import sys
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BEST = ROOT / "docs" / "benchmark-scores.json"
README = ROOT / "README.md"
MIN_ASKED = 10
START = "<!-- benchmark:start -->"
END = "<!-- benchmark:end -->"
COLUMNS = {"java": "Java (JDTLS)", "kotlin": "Kotlin (Kotlin LSP)"}


def merge(best, run):
    """Raise the best score of each request that this run beat."""
    language = run["language"]
    kept = best.setdefault(language, {})
    for name, score in run["methods"].items():
        if score["total"] < MIN_ASKED:
            continue
        percent = round(100 * score["agree"] / score["total"], 1)
        old = kept.get(name)
        if old is None or percent > old["percent"]:
            kept[name] = {
                "lsp": score["lsp"],
                "priority": score["priority"],
                "percent": percent,
                "date": date.today().isoformat(),
            }


def label(name):
    """`callHierarchy` -> `Call hierarchy`."""
    words = re.sub(r"(?<!^)([A-Z])", r" \1", name).lower()
    return words[:1].upper() + words[1:]


def table(best):
    names = {name for scores in best.values() for name in scores}

    def priority(name):
        for scores in best.values():
            if name in scores:
                return scores[name]["priority"]

    rows = [
        "| Feature | Priority | " + " | ".join(COLUMNS.values()) + " |",
        "| --- | --- | " + " | ".join("---:" for _ in COLUMNS) + " |",
    ]
    for name in sorted(names, key=lambda name: (priority(name), name)):
        cells = []
        for language in COLUMNS:
            score = best.get(language, {}).get(name)
            cells.append("–" if score is None else f"{score['percent']:g}%")
        rows.append(f"| {label(name)} | {priority(name)} | " + " | ".join(cells) + " |")
    rows.append("")
    rows.append(
        "Each value is how many answers agree with the other server, in the best "
        "benchmark run so far (`P0` is the most important). A scheduled run "
        "compares both servers on real projects every hour. See "
        "[Development](docs/development.md#benchmark). `–` means no run asked "
        "enough questions yet."
    )
    return "\n".join(rows)


def main(paths):
    best = json.loads(BEST.read_text()) if BEST.exists() else {}
    for path in paths:
        merge(best, json.loads(Path(path).read_text()))
    BEST.write_text(json.dumps(best, indent=2, sort_keys=True) + "\n")
    readme = README.read_text()
    if START not in readme or END not in readme:
        sys.exit(f"README.md has no {START} / {END} markers")
    head, rest = readme.split(START, 1)
    tail = rest.split(END, 1)[1]
    README.write_text(f"{head}{START}\n{table(best)}\n{END}{tail}")


if __name__ == "__main__":
    main(sys.argv[1:])
