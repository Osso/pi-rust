"""Shared helpers for saved Pi transcripts. Copy this file alongside any script that imports it."""

from datetime import datetime, timezone
import re


SESSION_STEM = re.compile(
    r"(?:\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z_)?"
    r"([0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})",
    re.ASCII,
)


def iso_time(text):
    """Parse an ISO timestamp, treating an omitted time zone as UTC."""
    value = datetime.fromisoformat(text.replace("Z", "+00:00"))
    return value if value.tzinfo else value.replace(tzinfo=timezone.utc)


def session_key(path):
    """Match a transcript by UUID, regardless of its filename timestamp."""
    match = SESSION_STEM.fullmatch(path.stem)
    return match[1].lower() if match else path.stem


def newest_session_pairs(roots):
    """Keep each newest transcript's (root, path) pair in scan order."""
    newest = {}
    for root in roots:
        if not root.is_dir():
            raise SystemExit(f"not a session directory: {root}")
        for path in root.rglob("*.jsonl"):
            if "detached-jobs" in path.relative_to(root).parts:
                continue  # job files, not transcripts; they vanish when a job ends
            key = session_key(path)
            mtime = path.stat().st_mtime_ns
            previous = newest.get(key)
            if previous is None or mtime >= previous[0]:
                newest.pop(key, None)
                newest[key] = (mtime, root, path)
    return [(root, path) for _, root, path in newest.values()]


def newest_session_paths(roots):
    """Keep the newest copy of each Pi UUID or arbitrary filename stem across all roots."""
    return [path for _, path in newest_session_pairs(roots)]
