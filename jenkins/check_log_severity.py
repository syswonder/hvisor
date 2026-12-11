#!/usr/bin/env python3
"""Report warning lines and fail on serious messages in a BID console log."""

from __future__ import annotations

import argparse
import re
import sys
from collections import Counter
from pathlib import Path

from ci_config import bid_log_name


ANSI_RE = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
PREFIX = r"^\s*(?:\[\s*\d+(?:\.\d+)?\]\s*)?"
LEVEL = r"WARN(?:ING)?|ERROR|CRIT(?:ICAL)?|PANIC"
# U-Boot prints "Err: serial,vidconsole" to describe its stderr device.
LEVEL_RE = re.compile(
    rf"{PREFIX}(?:\[\s*({LEVEL}|ERR)(?=\s|\]|:)"
    rf"|({LEVEL})(?:\s*:|\s+CPU\d+\s+hvisor:))",
    re.I,
)
PANIC_RE = re.compile(
    rf"{PREFIX}(?:Oops:|BUG:|Kernel panic\b)|\b(?:panicked at\b|panic occurred:)",
    re.I,
)


def classify(line: str) -> str | None:
    if PANIC_RE.search(line):
        return "PANIC"
    match = LEVEL_RE.match(line)
    if match:
        level = (match[1] or match[2]).upper()
        return "WARN" if level.startswith("WARN") else level
    return None


def check_log(path: Path) -> int:
    counts: Counter[str] = Counter()
    try:
        with path.open(encoding="utf-8", errors="replace") as log:
            if path.stat().st_size == 0:
                print(f"[logcheck] empty console log: {path}", file=sys.stderr)
                return 1
            for number, raw in enumerate(log, 1):
                line = ANSI_RE.sub("", raw).rstrip()
                if level := classify(line):
                    counts[level] += 1
                    if counts[level] <= 20:
                        print(f"[logcheck] {path}:{number}: {level}: {line}")
    except OSError as exc:
        print(f"[logcheck] cannot read {path}: {exc}", file=sys.stderr)
        return 1

    summary = ", ".join(f"{level}={count}" for level, count in sorted(counts.items()))
    print(f"[logcheck] {path}: {summary or 'no severity markers'}")
    return int(any(level != "WARN" for level in counts))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bid", required=True, help="arch/board")
    args = parser.parse_args()
    return check_log(Path("logs") / bid_log_name(args.bid))


if __name__ == "__main__":
    raise SystemExit(main())
