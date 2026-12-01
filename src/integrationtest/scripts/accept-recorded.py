#!/usr/bin/env python3
"""Make the recorded answers of `just jdtls` / `just kotlin` the expectations.

`just jdtls` and `just kotlin` write what the other server answers each case
under a `//= jdtls` / `//= kotlinlsp` block below the case's `//= expected`
one (src/integrationtest/compat.rs). This script copies a recorded answer
into the `//= expected` block and removes the recorded blocks, so the case
files are ready to commit.

    src/integrationtest/scripts/accept-recorded.py                    # every case with a recording
    src/integrationtest/scripts/accept-recorded.py definition hover   # only paths containing one of these
    src/integrationtest/scripts/accept-recorded.py --dry-run          # say what would change
    src/integrationtest/scripts/accept-recorded.py --strip            # only remove the recorded blocks

By default a Java case takes its `jdtls` answer and a Kotlin case its
`kotlinlsp` one (`--from` picks one for both). A recorded answer that is a
server failure (`{"failed": ...}`) is not accepted, and neither is an empty
answer where the case expects something (`--accept-empty` takes those too):
both are listed so they can be looked at. The recorded blocks are removed
from every matched case either way.
"""

import argparse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
CASES = ROOT / "src" / "integrationtest" / "cases"
HEADER = "//="
EXPECTED = "//= expected"
RECORDERS = ("jdtls", "kotlinlsp")
DEFAULT_FROM = {"java": "jdtls", "kotlin": "kotlinlsp"}


def split_blocks(text):
    """The text before the first `//=` line, then each block as
    (header line, body), in order."""
    lines = text.splitlines(keepends=True)
    head, blocks = [], []
    for line in lines:
        if line.lstrip().startswith(HEADER):
            blocks.append([line.strip(), ""])
        elif blocks:
            blocks[-1][1] += line
        else:
            head.append(line)
    return "".join(head), [tuple(block) for block in blocks]


def normalized(body):
    """An answer as the harness compares it: no blank lines around it, one
    newline at the end, empty when there is nothing."""
    body = body.lstrip("\r\n").rstrip()
    return body + "\n" if body.strip() else ""


def is_expected(header):
    """`//= expected`, or `//= expected (pending)`, whose marker stays: the
    javak suite decides when it comes off."""
    return header == EXPECTED or header.startswith(EXPECTED + " ")


def language_of(path):
    return path.relative_to(CASES).parts[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("only", nargs="*", help="only the cases whose path contains one of these")
    parser.add_argument("--from", dest="source", choices=RECORDERS, help="the recorded answer to accept")
    parser.add_argument("--strip", action="store_true", help="remove the recorded blocks, change no expectation")
    parser.add_argument("--accept-empty", action="store_true", help="accept an empty answer over a non-empty expectation")
    parser.add_argument("--dry-run", action="store_true", help="change no file")
    args = parser.parse_args()

    changed, stripped, refused = [], [], []
    for path in sorted(CASES.rglob("*.case")):
        relative = str(path.relative_to(CASES))
        if args.only and not any(part in relative for part in args.only):
            continue
        text = path.read_text()
        head, blocks = split_blocks(text)
        recorded = {header.split()[1]: body for header, body in blocks
                    if header.split()[1:2] and header.split()[1] in RECORDERS}
        if not recorded:
            continue
        kept = [(header, body) for header, body in blocks if header.split()[1:2] not in [[r] for r in RECORDERS]]
        source = args.source or DEFAULT_FROM.get(language_of(path))
        answer = recorded.get(source)

        accept = not args.strip and answer is not None
        if accept:
            expected = next((normalized(body) for header, body in kept if is_expected(header)), "")
            answer = normalized(answer)
            if '"failed":' in answer:
                refused.append(f"{relative}: {source} failed: {answer.strip()}")
                accept = False
            elif not answer and expected and not args.accept_empty:
                refused.append(f"{relative}: {source} answered nothing")
                accept = False
            elif answer == expected:
                accept = False

        if accept:
            kept = [(header, answer if is_expected(header) else body) for header, body in kept]
            changed.append(relative)
        else:
            stripped.append(relative)

        rewritten = head + "".join(f"{header}\n{body}" for header, body in kept)
        rewritten = rewritten.rstrip("\n") + "\n" if rewritten.strip() else rewritten
        if not args.dry_run and rewritten != text:
            path.write_text(rewritten)

    verb = "would change" if args.dry_run else "changed"
    for relative in changed:
        print(f"{verb}: {relative}")
    print(f"\n{len(changed)} expectations {verb}, {len(stripped)} cases kept theirs.")
    if refused:
        print(f"\n{len(refused)} recorded answers not accepted:", file=sys.stderr)
        for line in refused:
            print(f"  {line}", file=sys.stderr)


if __name__ == "__main__":
    main()
