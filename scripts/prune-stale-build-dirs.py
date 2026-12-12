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
import stat
import time
from pathlib import Path
from uuid import uuid4

REPO = Path(__file__).resolve().parent.parent
HASH = re.compile(r"[0-9a-f]{16}")


def tree_stats(path: Path) -> tuple[int, int]:
    """Latest mtime in ns (including empty dirs) and apparent bytes, without following links."""
    newest = path.lstat().st_mtime_ns
    size = 0
    pending = [path]
    while pending:
        with os.scandir(pending.pop()) as entries:
            for entry in entries:
                info = entry.stat(follow_symlinks=False)
                newest = max(newest, info.st_mtime_ns)
                if stat.S_ISDIR(info.st_mode):
                    pending.append(Path(entry.path))
                else:
                    size += info.st_size
    return newest, size


UNIT_FIELDS = ("path", "target", "profile", "features", "compile_kind", "rustflags")


def unit_key(hash_dir: Path) -> tuple[str, ...]:
    """Group rebuilds of one variant even when dependency hashes or timestamps change."""
    keys = []
    try:
        fingerprints = sorted((hash_dir / "fingerprint").iterdir())
    except FileNotFoundError:
        return ()
    for path in fingerprints:
        if path.suffix != ".json":
            continue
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


def remove_stale_build(path: Path) -> None:
    # A partial deletion updates directory mtimes. Never rank those as a new build.
    retired = path.rename(path.with_name(f".pruning-{path.name}-{uuid4().hex}"))
    try:
        shutil.rmtree(retired)
    except OSError as error:
        raise OSError(f"could not remove {retired}: {error}") from error


def prune_versions(versions: list[Path], cutoff_ns: int) -> int:
    if len(versions) < 2:
        return 0
    stats = {path: tree_stats(path) for path in versions}
    newest = max(mtime for mtime, _ in stats.values())
    removed = 0
    for path, (mtime, size) in stats.items():
        if mtime < newest and mtime < cutoff_ns:
            remove_stale_build(path)
            removed += size
    return removed


def prune_build_dir(build: Path, cutoff: float) -> int:
    removed = 0
    cutoff_ns = int(cutoff * 1_000_000_000)
    for crate in build.iterdir():
        if not stat.S_ISDIR(crate.lstat().st_mode):
            continue
        units: dict[tuple[str, ...], list[Path]] = {}
        for path in crate.iterdir():
            if HASH.fullmatch(path.name) and stat.S_ISDIR(path.lstat().st_mode):
                if key := unit_key(path):
                    units.setdefault(key, []).append(path)
        for versions in units.values():
            removed += prune_versions(versions, cutoff_ns)
    return removed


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
    removed = 0
    for target in targets:
        for profile in ("debug", "release"):
            build = target / profile / "build"
            try:
                build.stat()
            except FileNotFoundError:
                continue
            with cargo_locks(target / profile) as idle:
                if idle:
                    removed += prune_build_dir(build, cutoff)
                else:
                    print(f"skipped {target / profile}: a cargo build is running")
    print(f"removed {removed / 2**30:.1f} GiB (apparent size); / has {shutil.disk_usage('/').free / 2**30:.1f} GiB free")


if __name__ == "__main__":
    try:
        main()
    except OSError as error:
        raise SystemExit(f"cache cleanup failed: {error}") from error
