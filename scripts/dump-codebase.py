#!/usr/bin/env python3
"""Concatenate Foliokey's text sources into one file for easy review/sharing.

Usage:
    python3 scripts/dump-codebase.py
    python3 scripts/dump-codebase.py --output /tmp/foliokey.txt
"""

from __future__ import annotations

import argparse
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUTPUT = ROOT / "foliokey-codebase.txt"

TEXT_SUFFIXES = {
    ".config",
    ".desktop",
    ".lock",
    ".md",
    ".py",
    ".rs",
    ".sh",
    ".svg",
    ".tex",
    ".toml",
    ".txt",
    ".yaml",
    ".yml",
}
TEXT_NAMES = {"PKGBUILD", "LICENSE", ".gitignore"}
SKIP_DIRS = {".git", "target", "pkg", "__pycache__", ".venv", "docs/_build"}
SKIP_PATH_PARTS = {"cargo-home"}


def is_text_file(path: Path) -> bool:
    return path.name in TEXT_NAMES or path.suffix.lower() in TEXT_SUFFIXES


def should_skip(path: Path, root: Path, output: Path) -> bool:
    relative = path.relative_to(root)
    parts = relative.parts

    if path == output:
        return True
    if any(part in SKIP_DIRS for part in parts):
        return True
    if any(part in SKIP_PATH_PARTS for part in parts):
        return True
    # makepkg extracts a duplicate source tree here; only src/*.rs are wanted.
    if len(parts) >= 2 and parts[0] == "src" and parts[1].startswith("foliokey-"):
        return True
    if relative.name == "foliokey-codebase.txt":
        return True
    return not is_text_file(path)


def collect_files(root: Path, output: Path) -> list[Path]:
    files = [
        path
        for path in root.rglob("*")
        if path.is_file() and not should_skip(path, root, output)
    ]
    return sorted(files, key=lambda p: p.relative_to(root).as_posix())


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help=f"output file (default: {DEFAULT_OUTPUT})",
    )
    args = parser.parse_args()

    output = args.output.resolve()
    files = collect_files(ROOT, output)
    output.parent.mkdir(parents=True, exist_ok=True)

    with output.open("w", encoding="utf-8", newline="\n") as out:
        out.write("FOLIOKEY CODEBASE\n")
        out.write("=" * 80 + "\n\n")
        for path in files:
            relative = path.relative_to(ROOT).as_posix()
            out.write(f"--- FILE: {relative} ---\n")
            try:
                text = path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                text = path.read_text(encoding="utf-8", errors="replace")
            out.write(text.rstrip("\n"))
            out.write("\n\n")

    print(f"wrote {output} ({len(files)} files)")


if __name__ == "__main__":
    main()
