# Pull request status in RPC mode

Source: `packages/coding-agent/extensions/default-footer/src/pull-request-rpc-status.ts` at 293fea626.

| Source | Rust | Proof |
| --- | --- | --- |
| `PULL_REQUEST_STATUS_KEY`, `formatPullRequestStatus` | `pull_request_rpc_status::{PULL_REQUEST_STATUS_KEY, format_pull_request_status}` | `repin5_rpc_footer_publishes_branch_pull_request`: private Git repository and fake github CLI; frozen/native status event and get_state value |
| `branchCanHavePullRequest` | `branch_can_have_pull_request` and existing PullRequestStatus branch filter | Existing no-branch/detached tests |
| `startPullRequestRpcStatus` | RPC start hook, FooterDataProvider branch subscription, PullRequestStatus timer, Drop stops and disposes | RPC status differential; existing polling/disposal tests |
