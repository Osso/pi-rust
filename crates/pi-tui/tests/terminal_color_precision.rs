use pi_tui::terminal_colors::RgbColor;

#[test]
fn rgb_color_preserves_binary64_channels() {
    let color = RgbColor {
        r: 0.0,
        g: 128.0,
        b: 255.0,
    };
    assert_eq!((color.r, color.g, color.b), (0.0, 128.0, 255.0));
    let numeric = RgbColor {
        r: -0.5,
        g: f64::INFINITY,
        b: f64::NAN,
    };
    assert_eq!(numeric.r, -0.5);
    assert_eq!(numeric.g, f64::INFINITY);
    assert!(numeric.b.is_nan());
}
