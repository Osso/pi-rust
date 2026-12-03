# Local TPS notification

- Each extension instance starts without a loop. `agent_start` resets its wall clock, completed requests, active request, and tool spans.
- A foreground request runs from `model_request_start` to `model_request_end`. Its first text, thinking, or tool-call delta marks first token. The last assistant `message_end` supplies its output tokens, including reasoning. Do not count an incomplete request.
- End-to-end TPS divides completed request output by their combined wall time. Report `TPS n/a` without positive time and output. Report median and maximum time to first token only for completed requests with a content delta. Count overlapping tool intervals once. Report other time only when at least 500 ms of loop time is outside both requests and tools.
- On `agent_end` with a UI, consume the loop start. Notify once at info level if elapsed time and the sum of assistant output tokens are positive. Input, output and total in the notice come from the end event's messages, not from the request timers. Without a UI, leave the start untouched.
- No live footer, periodic update, or shutdown notification. A new factory instance does not inherit the old instance's state.

Proof: [local TypeScript event replay](../porting/traceability/local-tps.md).
