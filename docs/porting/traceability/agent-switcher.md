
## Q18 native UTF-16

Render/input, labels, IDs and selection callbacks use `JsString`; preview normalization and ID truncation operate on UTF-16 units. Tests in `raw_error_consumer_components` written **unexecuted**, library compiler-blocked. No internal Node UTF-8 encoding.

Bug hunt 2026-11-30: `showAgentSwitcher` caller parity: no-store status `No agents to select`; the switcher opens with an empty agent list (Main thread row); a successful pick reports `Main thread selected` / `Agent selected: <id>`; an inactive pick shows `formatInactiveAgentSelectionMessage` and keeps the selector open. Proof: `agent_switcher_opens_without_agents_and_reports_the_selection`.
