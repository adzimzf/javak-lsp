#!/usr/bin/env python3
"""Scores the integration cases and compares them with the baseline.

    integration_score.py --log cargo-test.txt --cases src/integrationtest/cases \
        [--baseline baseline.json] [--write-baseline out.json] [--summary $GITHUB_STEP_SUMMARY]

The log is the output of `INTEGRATION=1 cargo test --lib integrationtest::cases::`.
A suite is one `<language>/<request>` directory; the test harness names each
file that disagreed only in the failure message, so per suite
passed = (the .case files in the directory) - (the N of "N of <suite> answered
differently"). A suite that failed without that message (a crash) counts as
entirely failed; a suite missing from the log counts as failed too.

The gate: no language (java, kotlin, interop) may score lower than the
baseline, with a tolerance of 0 (use --strict to also demand an improvement).
Exit codes: 0 ok, 1 regression, 2 the run produced nothing to score.
"""
import argparse, json, os, re, sys
from pathlib import Path

LANGUAGES = ("java", "kotlin", "interop")


def count_cases(root: Path):
    suites = {}
    for lang in LANGUAGES:
        base = root / lang
        if not base.is_dir():
            continue
        for request in sorted(p for p in base.iterdir() if p.is_dir()):
            n = sum(1 for _ in request.rglob("*.case"))
            if n:
                suites[f"{lang}/{request.name}"] = n
    return suites


def parse_log(text: str):
    status, failed = {}, {}
    for m in re.finditer(r"^test integrationtest::cases::(\w+)::(\w+) \.\.\. (\w+)", text, re.M):
        status[f"{m[1]}/{m[2]}"] = m[3]
    for m in re.finditer(r"(\d+) of (\w+/\w+) answered differently", text):
        failed[m[2]] = int(m[1])
    return status, failed


def pct(passed, total):
    return 100.0 * passed / total if total else 0.0


def score(totals, status, failed):
    suites = {}
    for name, total in totals.items():
        if status.get(name) == "ok":
            bad = 0
        elif name in failed:
            bad = min(failed[name], total)
        else:
            bad = total  # crashed, or never ran
        suites[name] = {"passed": total - bad, "total": total}
    langs = {}
    for lang in LANGUAGES:
        p = sum(v["passed"] for k, v in suites.items() if k.startswith(lang + "/"))
        t = sum(v["total"] for k, v in suites.items() if k.startswith(lang + "/"))
        langs[lang] = {"passed": p, "total": t, "percent": round(pct(p, t), 2)}
    p = sum(v["passed"] for v in langs.values())
    t = sum(v["total"] for v in langs.values())
    return {
        "overall": {"passed": p, "total": t, "percent": round(pct(p, t), 2)},
        "languages": langs,
        "suites": suites,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--log", required=True)
    ap.add_argument("--cases", required=True)
    ap.add_argument("--baseline")
    ap.add_argument("--write-baseline")
    ap.add_argument("--summary")
    ap.add_argument("--strict", action="store_true")
    a = ap.parse_args()

    totals = count_cases(Path(a.cases))
    status, failed = parse_log(Path(a.log).read_text(errors="replace"))
    if not any(k in status for k in totals):
        print("no integration suite ran: nothing to score (did the build fail?)", file=sys.stderr)
        return 2
    cur = score(totals, status, failed)

    base = None
    if a.baseline and Path(a.baseline).is_file():
        base = json.loads(Path(a.baseline).read_text())

    out = ["## Integration test success rate", "",
           "| Language | Passed | Total | Success rate | Baseline | Δ |", "|---|--:|--:|--:|--:|--:|"]
    regressions, improved = [], False
    rows = [(l, cur["languages"][l]) for l in LANGUAGES] + [("**all**", cur["overall"])]
    for name, v in rows:
        key = name if name in LANGUAGES else None
        b = (base["languages"][key] if key and base else (base["overall"] if base and not key else None))
        if b:
            d = v["percent"] - b["percent"]
            bcell, dcell = f'{b["percent"]:.2f}%', f"{d:+.2f}"
            if key and d < -1e-9:
                regressions.append(f'{key}: {v["percent"]:.2f}% < baseline {b["percent"]:.2f}%')
            if d > 1e-9:
                improved = True
        else:
            bcell, dcell = "–", "–"
        out.append(f'| {name} | {v["passed"]} | {v["total"]} | **{v["percent"]:.2f}%** | {bcell} | {dcell} |')

    out += ["", "<details><summary>Per request</summary>", "",
            "| Suite | Passed | Total | Success rate |", "|---|--:|--:|--:|"]
    for name, v in cur["suites"].items():
        out.append(f'| {name} | {v["passed"]} | {v["total"]} | {pct(v["passed"], v["total"]):.2f}% |')
    out += ["", "</details>", ""]
    if base is None:
        out.append("No baseline yet: this run sets it once it lands on the default branch.")
    elif regressions:
        out.append("**Regression** against the baseline:\n" + "\n".join(f"- {r}" for r in regressions))
    elif a.strict and not improved:
        out.append("**Not higher than the baseline** (strict mode).")
    else:
        out.append("Not below the baseline." if not improved else "Higher than the baseline.")
    text = "\n".join(out)
    print(text)
    if a.summary:
        with open(a.summary, "a") as f:
            f.write(text + "\n")

    if a.write_baseline:
        # The baseline only ever rises: per language, the best rate seen.
        new = json.loads(json.dumps(cur))
        new.pop("suites")  # the file only changes when a language improves
        if base:
            for l in LANGUAGES:
                if base["languages"].get(l, {}).get("percent", -1) > new["languages"][l]["percent"]:
                    new["languages"][l] = base["languages"][l]
            p = sum(v["passed"] for v in new["languages"].values())
            t = sum(v["total"] for v in new["languages"].values())
            new["overall"] = {"passed": p, "total": t, "percent": round(pct(p, t), 2)}
        Path(a.write_baseline).write_text(json.dumps(new, indent=2) + "\n")
        print(f'baseline written: {new["overall"]["percent"]:.2f}%')

    if regressions or (base is not None and a.strict and not improved):
        return 1
    return 0


sys.exit(main())
