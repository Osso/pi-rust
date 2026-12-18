# Prompt-cache drop reason

- The OpenAI chat-completions stream parser records a chunk's nonempty top-level `provider` string on the assistant message as `upstreamProvider`. The field is optional in session JSONL; absent means unknown. It is display metadata only and never appears in provider request payloads.
- The TUI warns when an assistant turn's prompt cache read drops: to zero from a positive previous read, or by at least 4096 tokens to at most half of the previous read. The warning is skipped for failed turns and across a compaction boundary.
- When both adjacent successful turns have a known different `upstreamProvider`, the warning appends ` (host changed: A → B)` before the final period. Otherwise the warning is unchanged. Example: `Warning: Prompt cache reuse dropped from 224.3k to 0 tokens (host changed: Wafer → DeepInfra).`
- Tests: `openai_completions::chat_stream_records_upstream_provider_and_omits_it_from_provider_requests`, `transcript_rendering::cache_drop_warning_shows_host_changed_reason_in_replayed_and_live_transcripts`, and `transcript_rendering::cache_drop_warning_omits_reason_when_hosts_match_or_are_unknown`.
