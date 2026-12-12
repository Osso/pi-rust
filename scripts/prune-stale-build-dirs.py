#!/usr/bin/env python3
"""Remove stale per-hash build dirs from the cargo target dirs of this repo.

Cargo keeps one `<profile>/build/<crate>/<hash>` dir per compilation unit
(lib, each test or bench target, build script) and per feature/flag set, and
never deletes old ones, so the shared target dirs grow by tens of GiB a day.
Remove an idle hash directory only when a newer build of the same variant
exists. A fingerprint name alone cannot distinguish package versions, features,
profiles or compiler flags. Keep directories without an identifiable variant.
Skip busy profiles and hold their cargo locks while pruning.

Usage: scripts/prune-stale-build-dirs.py [--idle-minutes N] [target dirs...]
Default target dirs: target/refactor, target/verify, target.
"""
import argparse
import contextlib
import fcntl
import json
import os
import re
import shutil
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
HASH = re.compile(r"[0-9a-f]{16}")


def newest_mtime(path: Path) -> float:
    """Latest mtime of the dir, its subdirs and files (an empty new dir counts as new)."""
    newest = 0.0
    for dirpath, _, files in os.walk(path):
        try:
            newest = max(newest, os.lstat(dirpath).st_mtime)
        except FileNotFoundError:
            pass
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


UNIT_FIELDS = ("path", "target", "profile", "features", "compile_kind", "rustflags")


def unit_key(hash_dir: Path) -> tuple[str, ...]:
    """Group rebuilds of one variant even when dependency hashes or timestamps change."""
    keys = []
    for path in sorted((hash_dir / "fingerprint").glob("*.json")):
        try:
            data = json.loads(path.read_bytes())
            if not data["target"]:  # Cargo omits unit identity on build-script outputs.
                return ()
            variant = [data[field] for field in UNIT_FIELDS]
            keys.append(json.dumps([path.name, variant]))
        except (FileNotFoundError, ValueError, KeyError, TypeError) as error:
            print(f"kept {hash_dir}: cannot identify {path.name}: {error}")
            return ()
    return tuple(keys)


def prune_build_dir(build: Path, cutoff: float) -> int:
    freed = 0
    for crate in build.iterdir():
        hashes = [h for h in crate.iterdir() if h.is_dir() and HASH.fullmatch(h.name)] if crate.is_dir() else []
        units: dict[tuple[str, ...], list[Path]] = {}
        for hash_dir in hashes:
            key = unit_key(hash_dir)
            if key:
                units.setdefault(key, []).append(hash_dir)
        for versions in units.values():
            dated = sorted((newest_mtime(h), h) for h in versions)
            for mtime, stale in dated[:-1]:
                if mtime < cutoff:
                    freed += tree_size(stale)
                    shutil.rmtree(stale, ignore_errors=True)
    return freed


@contextlib.contextmanager
def cargo_locks(profile: Path):
    """Yield True while holding every cargo lock of `profile`, False if a build holds one."""
    with contextlib.ExitStack() as stack:
        for name in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"):
            # Opening creates a missing lock file, so a build starting now waits on it.
            handle = stack.enter_context(open(profile / name, "a"))
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                yield False
                return
        yield True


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
            if not build.is_dir():
                continue
            with cargo_locks(target / profile) as idle:
                if idle:
                    freed += prune_build_dir(build, cutoff)
                else:
                    print(f"skipped {target / profile}: a cargo build is running")
    print(f"freed {freed / 2**30:.1f} GiB; / has {shutil.disk_usage('/').free / 2**30:.1f} GiB free")


if __name__ == "__main__":
    main()
