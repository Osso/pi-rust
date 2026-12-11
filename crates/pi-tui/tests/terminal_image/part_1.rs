//! Terminal image detection, encoding, and cell sizing.

use super::*;

#[test]
fn detects_iterm2_image_lines() {
    assert!(is_image_line(
        "\x1b]1337;File=size=100,100;inline=1:base64encodeddata==\x07"
    ));
    assert!(is_image_line(
        "Some text \x1b]1337;File=size=100,100;inline=1:base64data==\x07 more text"
    ));
    assert!(is_image_line(
        "Regular text ending with \x1b]1337;File=inline=1:base64data==\x07"
    ));
    assert!(is_image_line("\x1b]1337;File=:\x07"));
}

#[test]
fn detects_kitty_image_lines() {
    assert!(is_image_line(
        "\x1b_Ga=T,f=100,t=f,d=base64data...\x1b\\\x1b_Gm=i=1;\x1b\\"
    ));
    assert!(is_image_line("Output: \x1b_Ga=T,f=100;data...\x1b\\\x1b_Gm=i=1;\x1b\\"));
    assert!(is_image_line("  \x1b_Ga=T,f=100...\x1b\\\x1b_Gm=i=1;\x1b\\  "));
}

#[test]
fn rejects_non_image_lines() {
    assert!(!is_image_line(
        "This is just a regular text line without any escape sequences"
    ));
    assert!(!is_image_line("\x1b[31mRed text\x1b[0m and \x1b[32mgreen text\x1b[0m"));
    assert!(!is_image_line("\x1b[1A\x1b[2KLine cleared and moved up"));
    assert!(!is_image_line("Some text with ]1337;File but missing ESC at start"));
    assert!(!is_image_line("Some text with _G but missing ESC at start"));
    assert!(!is_image_line(""));
    assert!(!is_image_line("\n\n"));
    assert!(!is_image_line("/path/to/File_1337_backup/image.jpg"));
}

#[test]
fn detects_very_long_image_lines() {
    let long_line = format!(
        "Text prefix \x1b]1337;File=size=800,600;inline=1:{}{}",
        "A".repeat(300_000),
        " suffix"
    );
    assert!(is_image_line(&long_line));
}

#[test]
fn detects_unknown_terminal_as_conservative() {
    let caps = detect_capabilities_in(&env(), || false);
    assert_eq!(caps.images, None);
    assert!(!caps.true_color);
    assert!(!caps.hyperlinks);
}

#[test]
fn detects_tmux_hyperlink_forwarding() {
    let mut environment = env();
    environment.tmux = true;
    environment.term_program = Some("ghostty".to_string());
    let caps = detect_capabilities_in(&environment, || true);
    assert_eq!(caps.images, None);
    assert!(caps.hyperlinks);

    let caps = detect_capabilities_in(&environment, || false);
    assert_eq!(caps.images, None);
    assert!(!caps.hyperlinks);
}

#[test]
fn detects_tmux_from_term_name() {
    let mut environment = env();
    environment.term = Some("tmux-256color".to_string());
    environment.term_program = Some("iterm.app".to_string());
    assert!(detect_capabilities_in(&environment, || true).hyperlinks);
    assert!(!detect_capabilities_in(&environment, || false).hyperlinks);
}

#[test]
fn detects_screen_without_hyperlinks() {
    let mut environment = env();
    environment.term = Some("screen-256color".to_string());
    let caps = detect_capabilities_in(&environment, || true);
    assert_eq!(caps.images, None);
    assert!(!caps.hyperlinks);
}

#[test]
fn detects_alacritty_from_term_without_term_program() {
    let mut environment = env();
    environment.term = Some("alacritty".to_string());

    let caps = detect_capabilities_in(&environment, || false);

    assert_eq!(caps.images, None);
    assert!(caps.true_color);
    assert!(caps.hyperlinks);
}

#[test]
fn detects_known_terminals() {
    let cases = [
        ("TERM_PROGRAM", "ghostty", Some(ImageProtocol::Kitty), true, true),
        ("TERM_PROGRAM", "kitty", Some(ImageProtocol::Kitty), true, true),
        ("TERM_PROGRAM", "wezterm", Some(ImageProtocol::Kitty), true, true),
        ("TERM_PROGRAM", "rio", Some(ImageProtocol::Kitty), true, true),
        ("TERM_PROGRAM", "warpterminal", Some(ImageProtocol::Kitty), true, true),
        ("TERM_PROGRAM", "iterm.app", Some(ImageProtocol::Iterm2), true, true),
        ("TERM_PROGRAM", "vscode", None, true, true),
        ("TERM_PROGRAM", "alacritty", None, true, true),
    ];
    for (field, value, images, true_color, hyperlinks) in cases {
        let mut environment = env();
        if field == "TERM_PROGRAM" {
            environment.term_program = Some(value.to_string());
        }
        let caps = detect_capabilities_in(&environment, || false);
        assert_eq!(caps.images, images, "{value}");
        assert_eq!(caps.true_color, true_color, "{value}");
        assert_eq!(caps.hyperlinks, hyperlinks, "{value}");
    }
}

#[test]
fn detects_terminal_environment_flags() {
    let mut environment = env();
    environment.kitty_window_id = true;
    assert_eq!(
        detect_capabilities_in(&environment, || false).images,
        Some(ImageProtocol::Kitty)
    );

    let mut environment = env();
    environment.ghostty_resources_dir = true;
    assert_eq!(
        detect_capabilities_in(&environment, || false).images,
        Some(ImageProtocol::Kitty)
    );

    let mut environment = env();
    environment.wezterm_pane = true;
    assert_eq!(
        detect_capabilities_in(&environment, || false).images,
        Some(ImageProtocol::Kitty)
    );

    let mut environment = env();
    environment.warp_session_id = true;
    assert_eq!(
        detect_capabilities_in(&environment, || false).images,
        Some(ImageProtocol::Kitty)
    );

    let mut environment = env();
    environment.iterm_session_id = true;
    assert_eq!(
        detect_capabilities_in(&environment, || false).images,
        Some(ImageProtocol::Iterm2)
    );

    let mut environment = env();
    environment.wt_session = true;
    environment.term = Some("xterm-256color".to_string());
    let caps = detect_capabilities_in(&environment, || false);
    assert_eq!(caps.images, None);
    assert!(caps.true_color);
    assert!(caps.hyperlinks);

    let mut environment = env();
    environment.terminal_emulator = Some("jetbrains-jediterm".to_string());
    environment.term = Some("xterm-256color".to_string());
    let caps = detect_capabilities_in(&environment, || false);
    assert_eq!(caps.images, None);
    assert!(caps.true_color);
    assert!(!caps.hyperlinks);
}

#[test]
fn detects_truecolor_hints() {
    let mut environment = env();
    environment.color_term = Some("truecolor".to_string());
    assert!(detect_capabilities_in(&environment, || false).true_color);

    let mut environment = env();
    environment.color_term = Some("24bit".to_string());
    assert!(detect_capabilities_in(&environment, || false).true_color);
}

#[test]
fn encodes_iterm2_with_frozen_options_without_size_metadata() {
    assert_eq!(
        encode_iterm2(
            "AAAA",
            &pi_tui::terminal_image::Iterm2Options {
                width: Some(Iterm2Size::Number(2.0)),
                height: Some(Iterm2Size::Text("auto".into())),
                ..Default::default()
            }
        ),
        "\x1b]1337;File=inline=1;width=2;height=auto:AAAA\x07"
    );
}

#[test]
fn encodes_kitty_with_cursor_movement_controls() {
    let sequence = encode_kitty(
        "AAAA",
        &pi_tui::terminal_image::KittyEncodeOptions {
            columns: Some(2.0),
            rows: Some(2.0),
            move_cursor: Some(false),
            ..Default::default()
        },
    );
    assert!(sequence.starts_with("\x1b_Ga=T,f=100,q=2,C=1,c=2,r=2;"));
}

#[test]
fn emits_kitty_delete_commands() {
    assert_eq!(delete_kitty_image(42), "\x1b_Ga=d,d=I,i=42,q=2\x1b\\");
    assert_eq!(delete_all_kitty_images(), "\x1b_Ga=d,d=A,q=2\x1b\\");
}

#[test]
fn bounds_iterm2_image_metadata_to_the_reserved_rows() {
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
            let result = render_image(
                "AAAA",
                ImageDimensions {
                    width_px: 40,
                    height_px: 80,
                },
                &ImageRenderOptions {
                    max_width_cells: Some(18.0),
                    max_height_cells: Some(3.0),
                    ..Default::default()
                },
            )
            .expect("image");

            assert_eq!(result.rows, 3.0);
            assert!(result.sequence.contains("width=3;height=3"));
        },
    );
}

#[test]
fn renders_kitty_images_with_default_cursor_movement() {
    with_caps(kitty_caps(), || {
        set_cell_dimensions(CellDimensions {
            width_px: 10,
            height_px: 10,
        });
        let result = render_image(
            "AAAA",
            ImageDimensions {
                width_px: 20,
                height_px: 20,
            },
            &ImageRenderOptions {
                max_width_cells: Some(2.0),
                ..Default::default()
            },
        )
        .expect("image");
        assert!(!result.sequence.contains(",C=1,"));
        assert_eq!(result.rows, 2.0);
    });
}

#[test]
fn renders_kitty_images_without_cursor_movement_when_requested() {
    with_caps(kitty_caps(), || {
        set_cell_dimensions(CellDimensions {
            width_px: 10,
            height_px: 10,
        });
        let result = render_image(
            "AAAA",
            ImageDimensions {
                width_px: 20,
                height_px: 20,
            },
            &ImageRenderOptions {
                max_width_cells: Some(2.0),
                move_cursor: Some(false),
                ..Default::default()
            },
        )
        .expect("image");
        assert!(result.sequence.contains(",C=1,"));
        assert_eq!(result.rows, 2.0);
    });
}

#[test]
fn honors_max_height_by_reducing_rendered_width() {
    with_caps(kitty_caps(), || {
        set_cell_dimensions(CellDimensions {
            width_px: 10,
            height_px: 10,
        });
        let result = render_image(
            "AAAA",
            ImageDimensions {
                width_px: 10,
                height_px: 100,
            },
            &ImageRenderOptions {
                max_width_cells: Some(10.0),
                max_height_cells: Some(5.0),
                ..Default::default()
            },
        )
        .expect("image");
        assert_eq!(result.rows, 5.0);
        assert!(result.sequence.contains(",c=1,r=5"));
    });
}

#[test]
fn calculates_cell_sizes() {
    let cell = CellDimensions {
        width_px: 10,
        height_px: 10,
    };
    assert_eq!(
        calculate_image_cell_size(
            ImageDimensions {
                width_px: 100,
                height_px: 100
            },
            3.0,
            None,
            cell,
            false
        ),
        ImageCellSize {
            columns: 3.0,
            rows: 3.0
        }
    );
    assert_eq!(
        calculate_image_cell_size(
            ImageDimensions {
                width_px: 10,
                height_px: 100
            },
            10.0,
            Some(5.0),
            cell,
            false
        ),
        ImageCellSize {
            columns: 1.0,
            rows: 5.0
        }
    );
    assert_eq!(
        calculate_image_cell_size(
            ImageDimensions {
                width_px: 20,
                height_px: 20
            },
            2.0,
            None,
            cell,
            false
        ),
        ImageCellSize {
            columns: 2.0,
            rows: 2.0
        }
    );
    assert_eq!(
        calculate_image_rows(
            ImageDimensions {
                width_px: 100,
                height_px: 100
            },
            3.0,
            cell
        ),
        3.0
    );
}

#[test]
fn kitty_sizing_rounds_to_the_less_distorted_cell_count() {
    let dimensions = ImageDimensions {
        width_px: 615,
        height_px: 86,
    };
    let default_cells = CellDimensions {
        width_px: 9,
        height_px: 18,
    };
    let round_down = calculate_image_cell_size(dimensions, 60.0, None, default_cells, true);
    assert_eq!(round_down.columns, 60.0);
    assert_eq!(round_down.rows, 4.0);

    let different_cells = CellDimensions {
        width_px: 15,
        height_px: 28,
    };
    let round_up = calculate_image_cell_size(dimensions, 60.0, None, different_cells, true);
    assert_eq!(round_up.columns, 60.0);
    assert_eq!(round_up.rows, 5.0);
}
