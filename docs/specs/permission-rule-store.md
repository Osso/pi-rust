# Permission rule store

Match `coding-agent/src/core/permissions/rule-store.ts` at `258073c32`.
[Module map](../porting/traceability/rule-store.md).

## Contract

- [x] Match allow rules by tool name and exact rule content. Deduplicate while preserving insertion
  order.
- [x] Load global and project permission-rule layers separately. A project array must not hide user
  rules for the same tool.
- [x] Load `.pi/settings.local.json` only when the project is trusted. Untrusted local rules never
  suppress permission review.
- [x] Keep session updates in memory. Persist other destinations only when both cwd and agent
  directory are configured.
- [x] Propagate persisted-write failures. Never discard them or allow the tool call as if the write
  succeeded.
- [x] Build Bash rules from the raw command string and other rules from compact JSON.
- [x] Merge and dedupe persisted rules without dropping unrelated settings.
- [x] Replace an existing top-level `permissionRules` value in place. Preserve following whitespace
  and indent new lines with the property's spaces/tabs.
- [x] Treat only a top-level string followed by a colon as a property name. Append a missing property
  before the final object brace using the frozen compact/pretty rules.
- [x] Read, merge and save persisted rules under the settings-file lock (`core::settings_file_lock`) the settings manager takes, so neither writer loses the other's change (QA round 95 follow-up, 2026-12-08). `permission_rule_store::persisting_a_rule_waits_for_the_settings_lock_held_by_another_writer`.
- [x] Persist rules with the same atomic settings-file replacement as the [settings manager](settings-manager.md) (Supervisor-approved 2026-12-08).
- [x] Report corrupt settings with the exact path and parser message; leave the file unchanged.
- [x] Preserve unrelated settings bytes and native UTF-16 rule content.

## Proof

- The pinned oracle compares exact persisted bytes and errors in both directions across all three
  destinations, formatting fixtures, session layers, and trust states.
- Native tests cover rule matching, deduplication, writer callbacks, error propagation, local trust,
  corrupt JSON, property detection, and indentation.
- MCP prompt and AgentSession tests prove stored rules skip review and write failures propagate.
