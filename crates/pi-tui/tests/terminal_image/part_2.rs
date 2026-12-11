//! Terminal image dimensions, hyperlinks, fallbacks, and probes.

use super::*;

#[test]
fn reads_png_dimensions() {
    let mut bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&640u32.to_be_bytes());
    bytes.extend_from_slice(&480u32.to_be_bytes());
    let encoded = pi_js_compat::base64::btoa(&bytes);
    assert_eq!(
        get_png_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 640,
            height_px: 480
        })
    );
    assert_eq!(get_png_dimensions("AAAA"), None);
}

#[test]
fn reads_jpeg_dimensions() {
    let bytes = [0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x64, 0x00, 0xc8, 0x00];
    let encoded = pi_js_compat::base64::btoa(&bytes);
    assert_eq!(
        get_jpeg_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 200,
            height_px: 100
        })
    );
    assert_eq!(get_jpeg_dimensions("AAAA"), None);
}

#[test]
fn reads_gif_dimensions() {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(&320u16.to_le_bytes());
    bytes.extend_from_slice(&240u16.to_le_bytes());
    bytes.extend_from_slice(&[0, 0, 0, 0]);
    let encoded = pi_js_compat::base64::btoa(&bytes);
    assert_eq!(
        get_gif_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 320,
            height_px: 240
        })
    );
    assert_eq!(get_gif_dimensions("AAAA"), None);
}

#[test]
fn reads_webp_dimensions() {
    let mut vp8x = b"RIFF".to_vec();
    vp8x.extend_from_slice(&[0, 0, 0, 0]);
    vp8x.extend_from_slice(b"WEBP");
    vp8x.extend_from_slice(b"VP8X");
    vp8x.extend_from_slice(&[0, 0, 0, 0]);
    vp8x.extend_from_slice(&[0, 0, 0, 0]);
    vp8x.extend_from_slice(&[0x3f, 0x02, 0x00]);
    vp8x.extend_from_slice(&[0x8f, 0x01, 0x00]);
    let encoded = pi_js_compat::base64::btoa(&vp8x);
    assert_eq!(
        get_webp_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 576,
            height_px: 400
        })
    );

    let mut vp8l = b"RIFF".to_vec();
    vp8l.extend_from_slice(&[0, 0, 0, 0]);
    vp8l.extend_from_slice(b"WEBP");
    vp8l.extend_from_slice(b"VP8L");
    vp8l.extend_from_slice(&[0, 0, 0, 0]);
    vp8l.push(0x2f);
    let bits: u32 = (639) | ((479) << 14);
    vp8l.extend_from_slice(&bits.to_le_bytes());
    vp8l.extend_from_slice(&[0; 5]);
    let encoded = pi_js_compat::base64::btoa(&vp8l);
    assert_eq!(
        get_webp_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 640,
            height_px: 480
        })
    );

    let mut vp8 = b"RIFF".to_vec();
    vp8.extend_from_slice(&[0, 0, 0, 0]);
    vp8.extend_from_slice(b"WEBP");
    vp8.extend_from_slice(b"VP8 ");
    vp8.extend_from_slice(&[0; 10]);
    vp8.extend_from_slice(&300u16.to_le_bytes());
    vp8.extend_from_slice(&200u16.to_le_bytes());
    let encoded = pi_js_compat::base64::btoa(&vp8);
    assert_eq!(
        get_webp_dimensions(&encoded),
        Some(ImageDimensions {
            width_px: 300,
            height_px: 200
        })
    );

    assert_eq!(get_webp_dimensions("AAAA"), None);
}

#[test]
fn dispatches_image_dimensions_by_mime_type() {
    let bytes = [0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x64, 0x00, 0xc8, 0x00];
    let encoded = pi_js_compat::base64::btoa(&bytes);
    assert_eq!(
        get_image_dimensions(&encoded, "image/jpeg"),
        Some(ImageDimensions {
            width_px: 200,
            height_px: 100
        })
    );
    assert_eq!(get_image_dimensions(&encoded, "image/png"), None);
    assert_eq!(get_image_dimensions(&encoded, "image/unknown"), None);
}

#[test]
fn wraps_text_in_osc8_hyperlinks() {
    assert_eq!(
        hyperlink("click me", "https://example.com"),
        "\x1b]8;;https://example.com\x1b\\click me\x1b]8;;\x1b\\"
    );
    assert_eq!(
        hyperlink("", "https://example.com"),
        "\x1b]8;;https://example.com\x1b\\\x1b]8;;\x1b\\"
    );
    let styled = "\x1b[4m\x1b[34mclick me\x1b[0m";
    let result = hyperlink(styled, "https://example.com");
    assert!(result.starts_with("\x1b]8;;https://example.com\x1b\\"));
    assert!(result.contains(styled));
    assert!(result.ends_with("\x1b]8;;\x1b\\"));
}

#[test]
fn hyperlink_rejects_urls_over_8192_utf16_units() {
    let boundary_url = "😀".repeat(4096);
    let linked = hyperlink("label", boundary_url.clone());
    assert!(linked.starts_with("\x1b]8;;"));

    let oversized_url = boundary_url + "x";
    assert_eq!(hyperlink("label", oversized_url), "label");
}

#[test]
fn builds_image_fallbacks() {
    with_caps(
        TerminalCapabilities {
            images: None,
            true_color: false,
            hyperlinks: false,
        },
        || {
            let home = std::env::var("HOME").unwrap_or_default();
            let path = format!("{home}/.pi/agent/shot.png");
            assert_eq!(
                image_fallback(
                    "image/png",
                    Some(ImageDimensions {
                        width_px: 1280,
                        height_px: 720
                    }),
                    Some(&JsString::from(&path))
                ),
                format!("[Image: {path} [image/png] 1280x720]")
            );
            assert_eq!(
                image_fallback(
                    "image/png",
                    Some(ImageDimensions {
                        width_px: 8,
                        height_px: 6
                    }),
                    None
                ),
                "[Image: [image/png] 8x6]"
            );
            assert_eq!(
                image_fallback(
                    "image/png",
                    Some(ImageDimensions {
                        width_px: 1,
                        height_px: 1
                    }),
                    Some(&JsString::from("clankolas.png"))
                ),
                "[Image: clankolas.png [image/png] 1x1]"
            );
        },
    );
}

#[test]
fn fallback_keeps_literal_absolute_filename_even_with_hyperlinks() {
    with_caps(
        TerminalCapabilities {
            images: None,
            true_color: false,
            hyperlinks: true,
        },
        || {
            let home = std::env::var("HOME").unwrap_or_default();
            let path = format!("{home}/.pi/agent/shot.png");
            let result = image_fallback(
                "image/png",
                Some(ImageDimensions {
                    width_px: 10,
                    height_px: 10,
                }),
                Some(&JsString::from(&path)),
            );
            assert_eq!(result, format!("[Image: {path} [image/png] 10x10]"));
        },
    );
}

#[test]
fn allocate_image_id_stays_in_signed_32_bit_range() {
    for _ in 0..64 {
        let id = allocate_image_id();
        assert!((1..=i32::MAX as u32).contains(&id));
    }
}

#[test]
fn default_cell_dimensions_match_the_source() {
    let _guard = CAPS_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(
        get_cell_dimensions(),
        CellDimensions {
            width_px: 9,
            height_px: 18
        }
    );
}

#[test]
fn node_ascii_dimension_headers_mask_the_high_bit() {
    let mut gif = b"GIF89a\x0a\x00\x14\x00".to_vec();
    for byte in &mut gif[..6] {
        *byte |= 0x80;
    }
    assert_eq!(
        get_gif_dimensions(pi_js_compat::base64::btoa(&gif)),
        Some(ImageDimensions {
            width_px: 10,
            height_px: 20
        })
    );
}

#[test]
fn node_ascii_webp_header_masks_the_high_bit() {
    let mut webp = vec![0; 30];
    webp[..4].copy_from_slice(b"RIFF");
    webp[8..12].copy_from_slice(b"WEBP");
    webp[12..16].copy_from_slice(b"VP8X");
    for index in (0..4).chain(8..16) {
        webp[index] |= 0x80;
    }
    assert_eq!(
        get_webp_dimensions(pi_js_compat::base64::btoa(&webp)),
        Some(ImageDimensions {
            width_px: 1,
            height_px: 1
        })
    );
}

#[test]
fn iterm2_number_options_use_javascript_number_strings() {
    assert_eq!(
        encode_iterm2(
            "AAAA",
            &pi_tui::terminal_image::Iterm2Options {
                width: Some(Iterm2Size::Number(1e21)),
                height: Some(Iterm2Size::Number(-0.0)),
                ..Default::default()
            }
        ),
        "\x1b]1337;File=inline=1;width=1e+21;height=0:AAAA\x07"
    );
}

#[test]
fn tmux_probe_requires_a_successful_exit() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let tmux = directory.path().join("tmux");
    for (exit, expected) in [(1, "false"), (0, "true")] {
        std::fs::write(
            &tmux,
            format!("#!/usr/bin/python3\nprint('hyperlinks')\nraise SystemExit({exit})\n"),
        )
        .unwrap();
        std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "part_2::tmux_probe_child", "--ignored"])
            .env("PATH", directory.path())
            .env("TMUX", "fixture")
            .env("PI_EXPECT_HYPERLINKS", expected)
            .output()
            .unwrap();
        assert!(output.status.success(), "tmux exit {exit}: {output:?}");
    }
}

#[test]
#[ignore = "child probe entry point"]
fn tmux_probe_child() {
    let expected = std::env::var("PI_EXPECT_HYPERLINKS").unwrap() == "true";
    assert_eq!(pi_tui::detect_capabilities().hyperlinks, expected);
}

#[test]
fn image_fractional_width_survives_default_height_derivation() {
    use pi_tui::{Component, Image, ImageOptions, ImageTheme};
    use std::rc::Rc;
    with_caps(
        TerminalCapabilities {
            images: Some(ImageProtocol::Iterm2),
            true_color: true,
            hyperlinks: true,
        },
        || {
            set_cell_dimensions(CellDimensions {
                width_px: 10,
                height_px: 20,
            });
            let mut image = Image::new(
                "AAAA",
                "image/png",
                Rc::new(ImageTheme {
                    fallback_color: Rc::new(Clone::clone),
                }),
                ImageOptions {
                    max_width_cells: Some(2.5),
                    ..Default::default()
                },
                Some(ImageDimensions {
                    width_px: 20,
                    height_px: 40,
                }),
            );
            let lines = image.render(80);
            assert_eq!(lines, ["", "\x1b[1A\x1b]1337;File=inline=1;width=2;height=2:AAAA\x07"]);
        },
    );
}

#[test]
fn image_nan_limits_propagate_into_cell_metadata_and_protocol() {
    with_caps(kitty_caps(), || {
        let dimensions = ImageDimensions {
            width_px: 20,
            height_px: 20,
        };
        let cells = CellDimensions {
            width_px: 10,
            height_px: 10,
        };
        set_cell_dimensions(cells);
        for (width, height) in [(f64::NAN, Some(2.0)), (2.0, Some(f64::NAN))] {
            let size = calculate_image_cell_size(dimensions, width, height, cells, true);
            assert!(size.columns.is_nan());
            assert!(size.rows.is_nan());
            let rendered = render_image(
                "AAAA",
                dimensions,
                &ImageRenderOptions {
                    max_width_cells: Some(width),
                    max_height_cells: height,
                    image_id: Some(42),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(rendered.rows.is_nan());
            assert!(!rendered.sequence.contains("c="));
            assert!(!rendered.sequence.contains("r="));
            set_capabilities(TerminalCapabilities {
                images: Some(ImageProtocol::Iterm2),
                true_color: true,
                hyperlinks: true,
            });
            let rendered = render_image(
                "AAAA",
                dimensions,
                &ImageRenderOptions {
                    max_width_cells: Some(width),
                    max_height_cells: height,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(rendered.rows.is_nan());
            assert_eq!(
                rendered.sequence,
                "\x1b]1337;File=inline=1;width=NaN;height=NaN:AAAA\x07"
            );
            set_capabilities(kitty_caps());
        }
    });
}

#[test]
fn image_render_cache_is_width_keyed_and_preserves_fallback_effects() {
    use pi_tui::{Component, Image, ImageOptions, ImageTheme};
    use std::{cell::Cell, rc::Rc};
    with_caps(
        TerminalCapabilities {
            images: None,
            true_color: true,
            hyperlinks: true,
        },
        || {
            let calls = Rc::new(Cell::new(0));
            let observed = calls.clone();
            let mut image = Image::new(
                "AAAA",
                "image/png",
                Rc::new(ImageTheme {
                    fallback_color: Rc::new(move |text| {
                        observed.set(observed.get() + 1);
                        JsString::from(format!("{}:", observed.get())) + text
                    }),
                }),
                ImageOptions {
                    image_id: Some(42),
                    ..Default::default()
                },
                Some(ImageDimensions {
                    width_px: 20,
                    height_px: 20,
                }),
            );
            let first = image.render(80);
            assert_eq!(calls.get(), 1);
            assert_eq!(image.render(80), first);
            assert_eq!(calls.get(), 1);
            set_capabilities(kitty_caps());
            assert_eq!(image.render(80), first);
            image.invalidate();
            assert!(image.render(80)[0].contains("i=42"));
            assert_eq!(calls.get(), 1);
            set_capabilities(TerminalCapabilities {
                images: None,
                true_color: true,
                hyperlinks: true,
            });
            let second = image.render(81);
            assert_eq!(calls.get(), 2);
            assert_ne!(second, first);
            assert_eq!(image.render(81), second);
            assert_eq!(calls.get(), 2);
        },
    );
}
