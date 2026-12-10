#!/usr/bin/env python3
"""Remove stale per-hash build dirs from the cargo target dirs of this repo.

Cargo keeps one `<profile>/build/<crate>/<hash>` dir per feature/flag set and
never deletes old ones, so the shared target dirs grow by tens of GiB a day.
A hash dir is removed when another hash of the same crate is newer and the dir
was not touched for `--idle-minutes` (default 60). A build that still needs a
removed dir rebuilds it.

Usage: scripts/prune-stale-build-dirs.py [--idle-minutes N] [target dirs...]
Default target dirs: target/refactor, target/verify, target.
"""
import argparse
import os
import re
import shutil
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
HASH = re.compile(r"[0-9a-f]{16}")


def newest_mtime(path: Path) -> float:
    newest = 0.0
    for dirpath, _, files in os.walk(path):
        for name in files:
            try:
                newest = max(newest, os.lstat(os.path.join(dirpath, name)).st_mtime)
            except FileNotFoundError:
                pass
    return newest


def tree_size(path: Path) -> int:
    total = 0
    for dirpath, _, files in os.walk(path):
        for name in files:
            try:
                total += os.lstat(os.path.join(dirpath, name)).st_size
            except FileNotFoundError:
                pass
    return total


def prune_build_dir(build: Path, cutoff: float) -> int:
    freed = 0
    for crate in build.iterdir():
        hashes = [h for h in crate.iterdir() if h.is_dir() and HASH.fullmatch(h.name)] if crate.is_dir() else []
        if len(hashes) < 2:
            continue
        dated = sorted((newest_mtime(h), h) for h in hashes)
        for mtime, stale in dated[:-1]:
            if mtime < cutoff:
                freed += tree_size(stale)
                shutil.rmtree(stale, ignore_errors=True)
    return freed


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--idle-minutes", type=int, default=60)
    parser.add_argument("targets", nargs="*")
    args = parser.parse_args()
    targets = [Path(t) for t in args.targets] or [REPO / "target/refactor", REPO / "target/verify", REPO / "target"]
    cutoff = time.time() - args.idle_minutes * 60
    freed = 0
    for target in targets:
        for profile in ("debug", "release"):
            build = target / profile / "build"
            if build.is_dir():
                freed += prune_build_dir(build, cutoff)
    print(f"freed {freed / 2**30:.1f} GiB; / has {shutil.disk_usage('/').free / 2**30:.1f} GiB free")


if __name__ == "__main__":
    main()
