# AI narration signature classifier

Source: `packages/ai/src/utils/narration.ts` at 293fea626, moved from coding-agent by 9e6b9eacd.

| Source | Rust | Proof |
| --- | --- | --- |
| decodeBase64 | shared `pi_js_compat::base64::atob` | frozen public-rendering signature corpus includes invalid and URL-safe input variants |
| readProtobufVarint, readProtobufField | bounded bytes and 32-bit field-key narrowing | same frozen corpus |
| isServerNarrationSignature | `pi_ai::is_server_narration_signature`; TextDecoder strips UTF-8 BOM and exact literal match | corpus; signed/private transform and bridge differential |

Signature IDs remain scalar; human text keeps UTF-16. No cryptographic validation is implied.
