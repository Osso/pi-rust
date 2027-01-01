#!/usr/bin/env python3
"""Run one of the eight CI test parts, building only the test programs that it runs.

Parts 1-2 run the unit tests of libraries, programs and examples. Parts 3-8 run the
integration tests in three groups of similar source size. The two parts of a group
build the same programs and run half of the tests each.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent.parent
PARTS_PER_GROUP = 2
TEST_GROUPS = 3
PARTS = PARTS_PER_GROUP * (TEST_GROUPS + 1)


def source_size(entry):
    directory = entry.with_suffix("")
    return entry.stat().st_size + sum(path.stat().st_size for path in directory.rglob("*.rs"))


def integration_test_sizes(metadata):
    """Source bytes by test name; `--test NAME` selects that name in every package."""
    sizes = {}
    for package in metadata["packages"]:
        for target in package["targets"]:
            if "test" in target["kind"]:
                size = source_size(Path(target["src_path"]))
                sizes[target["name"]] = sizes.get(target["name"], 0) + size
    return sizes


def group_by_size(sizes):
    """Put each name, largest first, into the group that is smallest so far."""
    groups = [[] for _ in range(TEST_GROUPS)]
    totals = [0] * TEST_GROUPS
    for name in sorted(sizes, key=lambda name: (-sizes[name], name)):
        smallest = totals.index(min(totals))
        groups[smallest].append(name)
        totals[smallest] += sizes[name]
    return groups


def part_arguments(part, sizes):
    group, position = divmod(part - 1, PARTS_PER_GROUP)
    if group == 0:
        targets = ["--lib", "--bins", "--examples"]
    else:
        targets = [word for name in group_by_size(sizes)[group - 1] for word in ("--test", name)]
    return [*targets, "--partition", f"slice:{position + 1}/{PARTS_PER_GROUP}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("part", type=int, choices=range(1, PARTS + 1), metavar=f"PART(1-{PARTS})")
    parser.add_argument("nextest", nargs=argparse.REMAINDER, help="more arguments for cargo nextest run")
    args = parser.parse_args()
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT
        )
    )
    # --workspace keeps the dependency features, and so the shared CI cache, the same in all parts.
    command = ["cargo", "nextest", "run", "--workspace", *args.nextest]
    os.execvp("cargo", command + part_arguments(args.part, integration_test_sizes(metadata)))


if __name__ == "__main__":
    main()
