# Plain-text clipboard copy

Authority: frozen `utils/clipboard.ts`,e731bb033,145lines.

- Prefer native clipboard writes outside Linux; catch rejection and use platform tools. Linux deliberately skips the native addon. A successful local write returns without OSC52. SSH_CONNECTION, SSH_CLIENT or MOSH_CONNECTION truthiness forces the OSC52 attempt even after native/tool success.
- Use pbcopy, clip, Termux then Wayland/X11 in source order. `pbcopy`, `clip`, and Termux use synchronous execution with Node UTF-8 and ignored output. X11 starts xclip then xsel outside Pi's process group, with piped stdin and ignored output; each writer has a5000ms timeout covering input and process exit. Writer errors, timeout, or nonzero exit advance to xsel or OSC52.
- At `e731bb033`, Wayland directly spawns detached `wl-copy -t text/plain`; it does not run a `which wl-copy` preflight. The writer helper used by X11 writes stdin, waits for the exit status, and falls back to X11 when the writer fails and `DISPLAY` is available. This replaces the prior preflight and fire-and-forget behavior at `258073c32`.
- OSC52 encodes Node UTF-8 as Base64 and writes ESC]52;c;payload BEL. Exactly100000 encoded characters is allowed; larger payloads are not written. Failure of every local/OSC52 mechanism rejects with `Failed to copy to clipboard`. Unhandled stdout errors retain native Node fields and reach the uncaught authority.
- No text-reading API, right-click clipboard paste or image-paste text fallback exists at this pin. Image paste retains only the frozen image-path behavior.

Windows process execution is the standing gap; a Linux fixture can prove win32 command selection only. Native clipboard packaging is a separate module. Independent task/timer teardown and next-tick ordering are scheduling gaps: private proofs keep the runtime alive to observe stdin/error completion, and compare original uncaught fields rather than promise-result file timing. No live display or real clipboard access is required for proof.
