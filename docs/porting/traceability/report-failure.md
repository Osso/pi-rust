# report-failure (`coding-agent/src/modes/interactive/report-failure.ts`)

## Re-pin e731bb033

VERIFIED: `reportAsyncFailure` converts rejected interactive actions into visible errors. Rust uses `report_async_action_failure` for submitted messages and asynchronous key actions; the debug handler also reports a failed prompt in chat. Viewed-child cycle tests cover the asynchronous error path.

VERIFIED: `reportSyncFailure` closes approval and sandbox selectors before a settings write, reports the write error, and does not show a success status. Rust restores the editor before each write. `approval_selector_closes_when_project_save_is_rejected` and `sandbox_selector_closes_when_project_save_is_rejected` pass 1/1 each for an untrusted project scope; successful approval, sandbox, and trust selector cases pass 3/3. [Interactive callsite trace](interactive-mode.md#re-pin-e731bb033-user-owned-interactive-agent-view).
