# Clipboard image

The clipboard image reader selects a platform source and returns image bytes and a MIME type.

- Termux short-circuits. On Wayland/WSL, try xclip only when wl-paste fails. If wl-paste succeeds with no supported image type or an empty image, do not read stale X11 clipboard data. Other headless Linux tries wl-paste only. WSL then tries PowerShell. If still absent and not Wayland, try native clipboard; never add a native→xclip fallback. Non-Linux uses native clipboard.
- MIME preference png/jpeg/webp/gif, then first image/*, retaining trimmed raw MIME in command argv. Xclip reads `TARGETS` first and requests only the selected advertised type; it does not probe unadvertised image types. JS trim/lowercase/truthiness and UTF-16 remain exact. Convert unsupported image formats to PNG. Return null if conversion is unavailable or fails.
- Photon Bun binaries (pin `258073c32`) try packaged WASM paths beside the executable, under its `photon/` directory, then in the current directory before the baked module path. A readable packaged copy must still load when the baked path is inaccessible. [Traceability](../porting/traceability/photon.md).
- Tools use actual process.env, not the dispatch environment option. List/read/PowerShell timeouts are1000/3000/5000ms; maxBuffer is50MiB. Use the [single sync authority](child-process-sync.md). Command result failures produce null; validation throws reject, except inside the PowerShell try/catch.
- PowerShell stages `pi-wsl-clip-<UUIDv4>.png` in the current Node tmpdir. Double apostrophes in the Windows path; require trimmed output exactly `ok`, nonempty bytes, and unconditional best-effort unlink. Random values are compared by v4 format, not equality.
- Native no-image/empty-image returns null; native failure rejects. Do not access a real clipboard during tests.

- [x] In a question answer's text editor use the configured image-paste key to append a screenshot marker and image; leave text unchanged with a warning if no image is available (`blocking_question_screenshot_reaches_tool_content`, `question_paste_without_image_keeps_text_and_reports_warning`; user request 2026-12-09). Normalize to the inline image limits and cap encoded bytes at 3 MiB per question image so a 16-image request fits the hub frame. See [structured questions](ask-questions.md).

## Proof

These tests use private fake commands or a fake native clipboard:

- `crates/pi-coding-agent/tests/clipboard_image.rs::termux_never_reads_the_clipboard`
- `crates/pi-coding-agent/tests/clipboard_image.rs::wayland_falls_back_to_xclip_when_wl_paste_is_missing`
  and `crates/pi-coding-agent/tests/clipboard_image.rs::empty_wayland_clipboard_does_not_fall_back_to_stale_x11_image`
- `crates/pi-coding-agent/tests/clipboard_image.rs::xclip_requests_only_the_advertised_image_type`
  and `crates/pi-coding-agent/tests/clipboard_image.rs::xclip_does_not_probe_unadvertised_types_when_targets_fail`
- `crates/pi-coding-agent/tests/clipboard_image.rs::wsl_uses_powershell_with_the_quoted_windows_path`
  checks successful staging and apostrophe escaping.
- `crates/pi-coding-agent/tests/clipboard_image.rs::converts_unsupported_clipboard_formats_to_png`
  and `crates/pi-coding-agent/tests/clipboard_image.rs::non_wayland_does_not_fall_back_to_xclip_when_the_native_clipboard_has_no_image`

## Known gaps

The native clipboard tests do not cover the full MIME preference and normalization rules,
command timeouts and buffer limits, PowerShell failure and cleanup paths, or native clipboard
failure. `crates/pi-coding-agent/tests/photon.rs::decodes_supported_formats_to_rgba_pixels`
checks decoding, not the packaged WASM search order.
