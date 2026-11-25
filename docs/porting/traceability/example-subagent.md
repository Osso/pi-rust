# index.ts — common-pin audit

Frozen: `packages/coding-agent/examples/extensions/subagent/index.ts`, `258073c32`. Native: `crates/pi-coding-agent/examples/extensions/subagent/index.rs` and `subagent/render.rs`.

Re-pin audit (2026-11-24): read-call labels use the shared range formatter;
JSONL non-object values are ignored; abort sends SIGTERM and sends SIGKILL after
five seconds if the child remains live. Native tests cover numeric-string range
labels and a real child that ignores SIGTERM. **UNVERIFIED-host:** TS oracle
coverage was not run because this host has Node v26.13.0 and the oracle requires
v26.11.1. The [15-row example audit](cli-example-delta-258073c32.md) records all lane dispositions.

## Export and branch coverage

token/usage/tool/result formatting and text extraction; exact UTF16 output caps; ordered concurrency (4)/task cap (8); private prompt file and child argv; stdout JSONL/stderr, usage/model/stop/error tracking, abort and cleanup; exclusive single/parallel/chain modes, scope/trust confirmation, replacement-string chaining, result details and expanded/collapsed renderers. Child --model is explicit agent configuration only; inherited model/thinking injection was removed in the predecessor.

## Proof and limits

`example_subagent` passes against the current frozen module: `/tmp/triage2-example_subagent.log`. [Detailed behavioral fixture mapping](extension-examples-n.md). Audit revalidates the module logic and visible output, not live providers or OS-fault behavior. Native embedding/owned snapshot and en-US locale mappings remain within the standing approvals.

Gap: exotic/wrong-typed input, OS faults, numeric extremes and runtime scheduling oddities follow the current parity bar; existing precise discrepancies remain in the linked mapping. No new dependency, API carrier, or semantic deviation.
