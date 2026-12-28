# Periodic checks

A project with a `periodic-checks.md` file gets a read-only audit sub-agent (`periodic-checks-audit`) at the interval in the `interval_seconds` field of that file.

## What it must do
- [x] Start no scheduled audit in a session whose conversation has not started (no message and no compaction entry). `/periodic-checks run` still starts one (`scheduled_audits_wait_for_the_first_message_but_a_manual_audit_does_not`).
- [x] Run the scheduled audits of a project in only one open session (user decision 2026-12-28): the first session with a started conversation whose interval ends. It holds a system lock on the project folder until it closes; then another session continues at its own next interval (`one_open_session_per_project_runs_the_scheduled_audits`).
- [x] Keep the countdown from the latest audit of the same session after a restart, and never overlap two audits of one session.

## Limits
- A project is one Git work tree: sessions in two work trees of a repository each have an audit.
- The lock works between sessions of one machine. Windows cannot open a folder this way: a scheduled audit there reports the error.
