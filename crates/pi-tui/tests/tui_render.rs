#[path = "support/components.rs"]
mod components;
#[path = "support/virtual_terminal.rs"]
mod virtual_terminal;

use pi_js_compat::js_json::JsString;
use std::cell::RefCell;
use std::rc::Rc;

use components::{render_count, set_lines, set_lines_owned, test_component};
use pi_tui::TUI;
use pi_tui::terminal_image::{
    CellDimensions, ImageProtocol, KittyEncodeOptions, TerminalCapabilities, delete_kitty_image, encode_kitty,
    reset_capabilities_cache, set_capabilities, set_cell_dimensions,
};
use pi_tui::tui::{TuiExt, TuiRenderer};
use virtual_terminal::{VirtualTerminal, concrete};

static CAPS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn kitty_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        images: Some(ImageProtocol::Kitty),
        true_color: true,
        hyperlinks: true,
    }
}

fn kitty(columns: u32, rows: u32, image_id: Option<u32>) -> JsString {
    encode_kitty(
        "AAAA",
        &KittyEncodeOptions {
            columns: Some(f64::from(columns)),
            rows: Some(f64::from(rows)),
            image_id,
            move_cursor: Some(false),
        },
    )
}

fn with_kitty_caps(test: impl FnOnce()) {
    let _guard = CAPS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set_capabilities(kitty_caps());
    set_cell_dimensions(CellDimensions {
        width_px: 10,
        height_px: 10,
    });
    test();
    reset_capabilities_cache();
    set_cell_dimensions(CellDimensions {
        width_px: 9,
        height_px: 18,
    });
}

fn wait<T: TuiExt>(tui: &Rc<T>, terminal: &Rc<RefCell<VirtualTerminal>>) {
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();
}

#[path = "tui_render/part_1.rs"]
mod part_1;

#[path = "tui_render/part_2.rs"]
mod part_2;
