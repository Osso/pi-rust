# Coordination message rendering

Match pinned `258073c32` `coordination-message.ts` and `coordination-visibility.ts`; [traceability](../porting/traceability/coordination-message.md) maps the wrapper, and [visibility/compaction trace](../porting/traceability/coordination-visibility.md) maps message classification and display text.

## What it must do

- [x] Hide only rendered lines; retain ordered child identities and raw text through hide/reveal/invalidation.
- [x] Forward expansion to immediate custom-message children and in-transit state to immediate user-message children; leave other component types untouched.
- [x] Wrap exactly new chat components for source-classified coordination, reading the current hide setting on render.
- [x] Keep replies to this session's own `ask_questions` requests visible when coordination hiding is enabled; remove the mailbox envelope and request ID from the displayed reply.
- [x] For a coordination message with one `From:` line and a first body line matching `[periodic-checks: …]`, display only that tag line.

## How it works

- [Source mapping](../porting/traceability/coordination-message.md)

## Implementation inventory

- `src/modes/interactive/components/coordination_message.rs`: conditional Container and typed child state forwarding.
- `crates/pi-coding-agent-interactive/src/modes/interactive/coordination_visibility.rs`: classify coordination messages and compact mailbox text.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: compact user text before rendering; classify/wrap new chat components.

## Tests asserting this spec

- `tests/coordination_message.rs`: pinned plain/rich state differential and raw identity test.
- `interactive_mode.rs::ui_tests::{coordination_question_reply_is_visible_and_compacted_when_hidden, periodic_coordination_message_shows_only_the_audit_tag, coordination_transcript_hides_and_restores_existing_components}`: actual chat consumer.
- `tests/coordination_visibility.rs::compacts_question_replies_and_periodic_audit_messages`: direct output and classification cases.

## Known gaps (current cycle)

- [x] Targeted post-commit proofs pass; see traceability.

## Out of scope

Full interactive-mode provisional-message lifecycle and global expansion handling remain separate Q13 work.
