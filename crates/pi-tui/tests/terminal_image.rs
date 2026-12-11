use pi_js_compat::js_json::JsString;
use std::sync::Mutex;

use pi_tui::terminal_image::{
    CellDimensions, ImageCellSize, ImageDimensions, ImageProtocol, ImageRenderOptions, Iterm2Size,
    TerminalCapabilities, TerminalEnvironment, allocate_image_id, calculate_image_cell_size, calculate_image_rows,
    delete_all_kitty_images, delete_kitty_image, detect_capabilities_in, encode_iterm2, encode_kitty,
    get_cell_dimensions, get_gif_dimensions, get_image_dimensions, get_jpeg_dimensions, get_png_dimensions,
    get_webp_dimensions, hyperlink, image_fallback, is_image_line, render_image, reset_capabilities_cache,
    set_capabilities, set_cell_dimensions,
};

static CAPS_LOCK: Mutex<()> = Mutex::new(());
fn with_caps(caps: TerminalCapabilities, test: impl FnOnce()) {
    let _guard = CAPS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    set_capabilities(caps);
    test();
    reset_capabilities_cache();
    set_cell_dimensions(CellDimensions {
        width_px: 9,
        height_px: 18,
    });
}

fn kitty_caps() -> TerminalCapabilities {
    TerminalCapabilities {
        images: Some(ImageProtocol::Kitty),
        true_color: true,
        hyperlinks: true,
    }
}

fn env() -> TerminalEnvironment {
    TerminalEnvironment::default()
}

#[path = "terminal_image/part_1.rs"]
mod part_1;

#[path = "terminal_image/part_2.rs"]
mod part_2;
