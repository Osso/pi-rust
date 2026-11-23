# index.ts frozen exports (Q1)

Reference: immutable `4f9e6f8a4`, 128 lines. Rust package root: `crates/pi-tui/src/lib.rs`.

Concrete frozen `TUI` maps to `TuiRenderer`, not the later shared trait. `index_exports::frozen_root_tui_constructs_and_renders` reproduces missing concrete constructor before the change, then renders through the exported root type on a capturing terminal.

Removed later root reexports: AltScreenFlashContainer; HStack/VStack/Stack options; ScrollView options; Marked/Tokens/Token; renderLatex/RenderLatexOptions; pathToFileURL; TuiMainScreen/render state; TuiAltScreen/options; ViewportTUI/isViewportTUI; TuiMode/TuiStopOptions/input listener types; compositeTuiLine; stripTerminalSequences/getOsc8LinkAtColumn. Internal modules remain for Q2/Q13, explicitly authorized by parent. All affected coding-agent imports now use those internal module paths. No component behavior changed.

Added missing root aliases `RootFlowLayout`/`RootLayoutRect` and `FlowRenderRegionLayout`. `OverlayUnfocusOptions` is represented by the existing Rust `OverlayHandle::unfocus_to(Option<ComponentRef>)` adaptation; no separate struct. KeyId is a String alias; Box maps to BoxComponent. Component/focus traits and event/poll/timer adaptations remain explicit in module traceability.

Remaining frozen root exports are unchanged: autocomplete, component/editor types, fuzzy, keybindings, keys, root compositor, StdinBuffer, terminal error/type, terminal colors, image utilities, container/fixed/render/flow/overlay types, four width/slice/truncate/wrap utilities. Their other module proofs belong to their owning slices; this row proves export mapping, not all component behavior.

`TerminalIoError` is a Rust stream-adaptation detail, not a frozen root export; interactive error consumers use `terminal::TerminalIoError`. First workspace check found two lingering root annotations; migrated without changing behavior.

## Re-pin 258073c32 delta (done)

The pin adds root exports `canonicalKeyId` and `decodeTypedText`, represented by `pi_tui::canonical_key_id` and `pi_tui::decode_typed_text`. `wrapTextWithAnsi` moves from `utils.ts` to `wrap-ansi.ts` but keeps the same package-root name; Rust continues to re-export `wrap_text_with_ansi`. The removed later exports listed above remain absent.

`index_exports::pinned_root_helpers_are_exported` exercises both new root functions and compiles the flow-layout aliases. The owning key, keybindings, typed-text and wrap-ANSI tests cover their behavior. Status: done.
