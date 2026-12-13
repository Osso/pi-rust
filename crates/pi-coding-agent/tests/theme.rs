//! Behavioral tests for `modes/interactive/theme` (ported from the TypeScript
//! theme-detection, theme-export, theme-picker, and scrollbar-theme tests).
//!
//! Environment- and process-global-dependent behavior runs in child processes
//! through `support/env_probe.rs`, which also isolates the global theme state.

#[path = "support/env_probe.rs"]
mod env_probe;

use pi_js_compat::js_json::JsString;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use tempfile::TempDir;

// Shared targets can reuse a test binary built in another checkout.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"))
}

fn fixture_package_dir() -> TempDir {
    let directory = tempfile::tempdir().expect("package fixture dir");
    fs::create_dir(directory.path().join("theme")).expect("theme dir");
    let themes = manifest_dir().join("theme");
    for name in ["dark.json", "light.json"] {
        fs::copy(themes.join(name), directory.path().join("theme").join(name)).expect("copy built-in theme");
    }
    directory
}

fn fixture_agent_dir() -> TempDir {
    let directory = tempfile::tempdir().expect("agent fixture dir");
    fs::create_dir(directory.path().join("themes")).expect("themes dir");
    directory
}

fn probe_environment(package_dir: &Path, agent_dir: &Path, extra: &[(&str, OsString)]) -> Vec<(String, OsString)> {
    let mut environment = vec![
        ("PI_PACKAGE_DIR".to_owned(), package_dir.as_os_str().to_owned()),
        ("PI_CODING_AGENT_DIR".to_owned(), agent_dir.as_os_str().to_owned()),
    ];
    for (name, value) in extra {
        environment.push(((*name).to_owned(), value.clone()));
    }
    environment
}

fn run_theme_probe(name: &str, package_dir: &Path, agent_dir: &Path, extra: &[(&str, OsString)]) -> Output {
    let environment = probe_environment(package_dir, agent_dir, extra);
    let environment: Vec<(&str, OsString)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    env_probe::run_probe(name, &environment)
}

fn read_json_file(path: &Path) -> serde_json::Value {
    let content = fs::read_to_string(path).expect("probe output must exist");
    serde_json::from_str(&content).expect("probe output must be JSON")
}

#[test]
#[ignore = "child process probe"]
fn theme_detection_probe() {
    if !env_probe::in_probe() {
        return;
    }
    theme_detection_cases::assert_environment_background();
    theme_detection_cases::assert_terminal_queries();
    theme_detection_cases::assert_auto_theme_settings();
}

#[test]
#[ignore = "child process probe"]
fn theme_export_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::{ThemeExportColors, get_theme_export_colors};

    assert_eq!(
        get_theme_export_colors(Some(&JsString::from("custom-export-vars"))),
        ThemeExportColors {
            page_bg: Some(JsString::from("#112233")),
            card_bg: Some(JsString::from("#223344")),
            info_bg: Some(JsString::from("#445566")),
        }
    );
    assert_eq!(
        get_theme_export_colors(Some(&JsString::from("custom-export-recursive"))),
        ThemeExportColors {
            page_bg: Some(JsString::from("#abcdef")),
            card_bg: Some(JsString::from("#005f87")),
            info_bg: None,
        }
    );
    assert_eq!(
        get_theme_export_colors(Some(&JsString::from("dark"))),
        ThemeExportColors {
            page_bg: Some(JsString::from("#18181e")),
            card_bg: Some(JsString::from("#1e1e24")),
            info_bg: Some(JsString::from("#3c3728")),
        }
    );
    assert_eq!(
        get_theme_export_colors(Some(&JsString::from("does-not-exist"))),
        ThemeExportColors::default()
    );
}

#[test]
#[ignore = "child process probe"]
fn theme_invalid_builtin_color_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::{
        ThemeExportColors, get_resolved_theme_colors, get_theme_export_colors,
    };

    let error = get_resolved_theme_colors(Some(&JsString::from("dark"))).unwrap_err();
    assert_eq!(error.label(), "Error");
    assert_eq!(error.message(), JsString::from("Invalid 256-color index: -1"));
    assert_eq!(
        get_theme_export_colors(Some(&JsString::from("dark"))),
        ThemeExportColors::default()
    );
}

#[test]
#[ignore = "child process probe"]
fn theme_picker_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::{get_available_themes, get_available_themes_with_paths};

    let output_path = std::env::var("THEME_PROBE_OUT").expect("THEME_PROBE_OUT");
    let with_paths: Vec<serde_json::Value> = get_available_themes_with_paths()
        .expect("available themes")
        .into_iter()
        .map(|info| {
            serde_json::json!({
                "name": info.name,
                "path": info.path,
            })
        })
        .collect();
    let output = serde_json::json!({
        "names": get_available_themes().expect("available themes"),
        "withPaths": with_paths,
    });
    fs::write(output_path, serde_json::to_string(&output).unwrap()).expect("write probe output");
}

#[test]
#[ignore = "child process probe"]
fn theme_global_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use std::cell::Cell;
    use std::rc::Rc;

    use pi_coding_agent::modes::interactive::theme::{
        ColorMode, ThemeColor, current_theme, get_theme_by_name, init_theme, on_theme_change, set_theme,
        set_theme_instance,
    };
    use pi_tui::terminal_image::{TerminalCapabilities, reset_capabilities_cache, set_capabilities};

    reset_capabilities_cache();
    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: false,
        hyperlinks: false,
    });
    let ansi256_theme = get_theme_by_name(&JsString::from("dark")).expect("dark theme");
    assert_eq!(ansi256_theme.get_color_mode(), ColorMode::Color256);
    assert!(ansi256_theme.get_fg_ansi(ThemeColor::Accent).starts_with("\x1b[38;5;"));

    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: true,
        hyperlinks: false,
    });
    let truecolor_theme = get_theme_by_name(&JsString::from("dark")).expect("dark theme");
    assert_eq!(truecolor_theme.get_color_mode(), ColorMode::Truecolor);
    assert!(
        truecolor_theme
            .get_fg_ansi(ThemeColor::Accent)
            .starts_with("\x1b[38;2;")
    );

    init_theme(Some(&JsString::from("missing-theme")), false).expect("dark fallback");
    assert_eq!(current_theme().name.as_ref(), Some(&JsString::from("dark")));

    let changes = Rc::new(Cell::new(0));
    let counter = Rc::clone(&changes);
    on_theme_change(Rc::new(move || counter.set(counter.get() + 1)));
    let result = set_theme(&JsString::from("light"), false).expect("light theme");
    assert!(result.success);
    assert_eq!(result.error, None);
    assert_eq!(current_theme().name.as_ref(), Some(&JsString::from("light")));
    assert_eq!(changes.get(), 1);

    let failure = set_theme(&JsString::from("does-not-exist"), false).expect("dark fallback");
    assert!(!failure.success);
    assert_eq!(
        failure.error.as_ref(),
        Some(&JsString::from("Theme not found: does-not-exist"))
    );
    assert_eq!(current_theme().name.as_ref(), Some(&JsString::from("dark")));

    let in_memory = std::sync::Arc::new(
        get_theme_by_name(&JsString::from("light"))
            .expect("light theme")
            .as_ref()
            .clone(),
    );
    set_theme_instance(in_memory);
    assert_eq!(current_theme().name.as_ref(), Some(&JsString::from("light")));

    let slash = set_theme(&JsString::from("bad/name"), false).expect("dark fallback");
    assert!(!slash.success);
    assert_eq!(slash.error.as_ref(), Some(&JsString::from("Theme not found: bad/name")));
}

#[test]
#[ignore = "child process probe"]
fn theme_resolved_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::get_resolved_theme_colors;

    let output_path = std::env::var("THEME_PROBE_OUT").expect("THEME_PROBE_OUT");
    let output = serde_json::json!({
        "dark": get_resolved_theme_colors(Some(&JsString::from("dark"))).unwrap(),
    });
    fs::write(output_path, serde_json::to_string(&output).unwrap()).expect("write probe output");
}

#[test]
#[ignore = "child process probe"]
fn theme_validation_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::load_theme_from_path;

    let write = |content: &str| {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("theme.json");
        fs::write(&path, content).unwrap();
        (directory, path)
    };

    assert_theme_schema_errors(write);
    let dark: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            std::env::var("PI_PACKAGE_DIR")
                .map(PathBuf::from)
                .unwrap()
                .join("theme/dark.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let mut slash = dark.clone();
    slash["name"] = serde_json::json!("a/b");
    let (_directory, path) = write(&serde_json::to_string(&slash).unwrap());
    assert_eq!(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            None
        )
        .unwrap_err()
        .to_string(),
        "Invalid theme name \"a/b\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
    );

    let mut bad = dark.clone();
    bad["name"] = serde_json::json!("bad-hex");
    bad["colors"]["extraColor"] = serde_json::json!("#fff");
    let (_directory, path) = write(&serde_json::to_string(&bad).unwrap());
    assert_eq!(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            None
        )
        .unwrap_err()
        .to_string(),
        "Invalid hex color: #fff"
    );

    let mut circular = dark.clone();
    circular["name"] = serde_json::json!("circular");
    circular["vars"] = serde_json::json!({"a": "b", "b": "a"});
    circular["colors"]["accent"] = serde_json::json!("a");
    let (_directory, path) = write(&serde_json::to_string(&circular).unwrap());
    assert_eq!(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            None
        )
        .unwrap_err()
        .to_string(),
        "Circular variable reference detected: a"
    );

    let mut missing_var = dark;
    missing_var["name"] = serde_json::json!("missing-var");
    missing_var["colors"]["accent"] = serde_json::json!("doesnotexist");
    let (_directory, path) = write(&serde_json::to_string(&missing_var).unwrap());
    assert_eq!(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            None
        )
        .unwrap_err()
        .to_string(),
        "Variable reference not found: doesnotexist"
    );
}

fn assert_theme_schema_errors(write: impl Fn(&str) -> (tempfile::TempDir, PathBuf)) {
    use pi_coding_agent::modes::interactive::theme::load_theme_from_path;
    let (_directory, path) = write("{\"name\":\"x\"}");
    let error = load_theme_from_path(
        &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(error.starts_with("Invalid theme \""));
    assert!(error.ends_with("\n\nOther errors:\n  - /: must have required properties colors"));
    assert!(!error.contains("Missing required color tokens"));

    let (_directory, path) = write("{\"name\":\"x\",\"colors\":{}}");
    let error = load_theme_from_path(
        &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("Missing required color tokens:\n  - accent\n"));
    assert!(!error.contains("Other errors"));

    let (_directory, path) = write("[]");
    assert!(
        load_theme_from_path(
            &JsString::from(path.to_str().expect("fixture path must be UTF-8")),
            None
        )
        .unwrap_err()
        .to_string()
        .contains("/: must be object")
    );
}

#[test]
#[ignore = "child process probe"]
fn theme_language_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::get_language_from_path;

    assert_eq!(
        get_language_from_path(&JsString::from("src/main.rs")),
        Some("rust".into())
    );
    assert_eq!(
        get_language_from_path(&JsString::from("src/app.TSX")),
        Some("typescript".into())
    );
    assert_eq!(
        get_language_from_path(&JsString::from("Makefile")),
        Some("makefile".into())
    );
    assert_eq!(
        get_language_from_path(&JsString::from("Dockerfile")),
        Some("dockerfile".into())
    );
    assert_eq!(get_language_from_path(&JsString::from("notes.unknown")), None);
    assert_eq!(get_language_from_path(&JsString::from("no-extension")), None);
    assert_eq!(get_language_from_path(&JsString::from("trailing.")), None);
}

#[test]
#[ignore = "child process probe"]
fn theme_unscoped_highlight_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::{ThemeColor, current_theme, highlight_code, init_theme};
    use pi_tui::terminal_image::{TerminalCapabilities, set_capabilities};

    set_capabilities(TerminalCapabilities {
        images: None,
        true_color: true,
        hyperlinks: false,
    });
    init_theme(Some(&JsString::from("light")), false).expect("load light theme");
    let code = JsString::from("plainIdentifier");
    let language = JsString::from("typescript");
    let highlighted = highlight_code(&code, Some(&language)).expect("highlight code");

    assert_eq!(highlighted, vec![current_theme().fg(ThemeColor::Text, &code)]);
}

#[test]
#[ignore = "child process probe"]
fn theme_missing_builtin_probe() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_coding_agent::modes::interactive::theme::{
        ThemeError, get_available_themes, get_available_themes_with_paths, get_theme_by_name, init_theme, set_theme,
        try_current_theme,
    };

    let package_dir = std::env::var("PI_PACKAGE_DIR").expect("PI_PACKAGE_DIR");
    let expected = format!("ENOENT: no such file or directory, open '{package_dir}/theme/dark.json'");

    assert_eq!(init_theme(None, false).unwrap_err().to_string(), expected);
    assert_eq!(get_available_themes().unwrap_err().to_string(), expected);
    assert_eq!(get_available_themes_with_paths().unwrap_err().to_string(), expected);
    // `getThemeByName` catches, so it returns undefined instead of throwing.
    assert!(get_theme_by_name(&JsString::from("dark")).is_none());
    // `setTheme` catches the requested theme, then the dark fallback re-throws.
    assert_eq!(
        set_theme(&JsString::from("light"), false).unwrap_err().to_string(),
        expected
    );
    assert_eq!(
        try_current_theme().unwrap_err(),
        ThemeError::NotInitialized,
        "failed init must not install a theme"
    );
    assert_eq!(
        ThemeError::NotInitialized.to_string(),
        "Theme not initialized. Call initTheme() first."
    );
}

mod theme_detection_cases {
    use super::JsString;
    use std::collections::BTreeMap;
    use std::time::Duration;

    use pi_coding_agent::modes::interactive::theme::{
        TerminalAutoThemeDetector, TerminalBackgroundThemeDetector, TerminalTheme, TerminalThemeDetection,
        ThemeDetectionConfidence, ThemeDetectionSource, ThemeQueryError, detect_terminal_background_from_env,
        detect_terminal_background_theme, detect_terminal_theme_for_auto, get_theme_for_rgb_color,
        parse_auto_theme_setting, resolve_theme_setting,
    };
    use pi_tui::terminal_colors::RgbColor;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn detection(
        theme: TerminalTheme,
        source: ThemeDetectionSource,
        detail: &str,
        high: bool,
    ) -> TerminalThemeDetection {
        TerminalThemeDetection {
            theme,
            source,
            detail: detail.to_owned(),
            confidence: if high {
                ThemeDetectionConfidence::High
            } else {
                ThemeDetectionConfidence::Low
            },
        }
    }

    struct Query {
        color: Option<RgbColor>,
        error: bool,
        color_scheme: Option<Result<Option<TerminalTheme>, ThemeQueryError>>,
        queried_timeout: std::cell::Cell<u64>,
    }

    impl TerminalBackgroundThemeDetector for Query {
        fn query_terminal_background_color(&self, timeout: Duration) -> Result<Option<RgbColor>, ThemeQueryError> {
            self.queried_timeout.set(timeout.as_millis() as u64);
            if self.error {
                return Err(ThemeQueryError("terminal write failed".to_owned()));
            }
            Ok(self.color)
        }
    }

    impl TerminalAutoThemeDetector for Query {
        fn query_terminal_color_scheme(
            &self,
            _timeout: Duration,
        ) -> Option<Result<Option<TerminalTheme>, ThemeQueryError>> {
            self.color_scheme.clone()
        }
    }

    pub(super) fn assert_environment_background() {
        assert_eq!(
            detect_terminal_background_from_env(&env(&[("COLORFGBG", "0;15")])),
            detection(
                TerminalTheme::Light,
                ThemeDetectionSource::ColorFgBg,
                "background color index 15",
                true
            )
        );
        assert_eq!(
            detect_terminal_background_from_env(&env(&[("COLORFGBG", "15;0")])),
            detection(
                TerminalTheme::Dark,
                ThemeDetectionSource::ColorFgBg,
                "background color index 0",
                true
            )
        );
        assert_eq!(
            detect_terminal_background_from_env(&env(&[("COLORFGBG", "0;7;15")])).theme,
            TerminalTheme::Light
        );
        assert_eq!(
            detect_terminal_background_from_env(&env(&[])),
            detection(
                TerminalTheme::Dark,
                ThemeDetectionSource::Fallback,
                "no terminal background hint found",
                false
            )
        );
    }

    pub(super) fn assert_terminal_queries() {
        let queried = Query {
            color: Some(RgbColor {
                r: 250.0,
                g: 250.0,
                b: 250.0,
            }),
            error: false,
            color_scheme: None,
            queried_timeout: std::cell::Cell::new(0),
        };
        let result =
            detect_terminal_background_theme(&queried, Duration::from_millis(250), &env(&[("COLORFGBG", "15;0")]));
        assert_eq!(queried.queried_timeout.get(), 250);
        assert_eq!(
            result,
            detection(
                TerminalTheme::Light,
                ThemeDetectionSource::TerminalBackground,
                "OSC 11 background rgb(250, 250, 250)",
                true
            )
        );

        let no_color = Query {
            color: None,
            error: false,
            color_scheme: None,
            queried_timeout: std::cell::Cell::new(0),
        };
        assert_eq!(
            detect_terminal_background_theme(&no_color, Duration::from_millis(250), &env(&[("COLORFGBG", "15;0")])),
            detection(
                TerminalTheme::Dark,
                ThemeDetectionSource::ColorFgBg,
                "background color index 0",
                true
            )
        );

        let failing = Query {
            color: None,
            error: true,
            color_scheme: None,
            queried_timeout: std::cell::Cell::new(0),
        };
        assert_eq!(
            detect_terminal_background_theme(&failing, Duration::from_millis(250), &env(&[("COLORFGBG", "0;15")])),
            detection(
                TerminalTheme::Light,
                ThemeDetectionSource::ColorFgBg,
                "background color index 15",
                true
            )
        );

        let scheme_dark = Query {
            color: None,
            error: false,
            color_scheme: Some(Ok(Some(TerminalTheme::Dark))),
            queried_timeout: std::cell::Cell::new(0),
        };
        assert_eq!(
            detect_terminal_theme_for_auto(&scheme_dark, Duration::from_millis(100), &env(&[("COLORFGBG", "0;15")])),
            TerminalTheme::Dark
        );

        let scheme_failing = Query {
            color: Some(RgbColor {
                r: 250.0,
                g: 250.0,
                b: 250.0,
            }),
            error: false,
            color_scheme: Some(Err(ThemeQueryError("color-scheme query failed".to_owned()))),
            queried_timeout: std::cell::Cell::new(0),
        };
        assert_eq!(
            detect_terminal_theme_for_auto(&scheme_failing, Duration::from_millis(100), &env(&[])),
            TerminalTheme::Light
        );
    }

    #[test]
    fn osc_and_direct_rgb_keep_nonfinite_and_fractional_numbers() {
        use pi_tui::terminal_colors::parse_osc11_background_color;
        let overflow = parse_osc11_background_color(format!("\x1b]11;rgb:{}/0/0\x07", "f".repeat(300))).unwrap();
        assert!(overflow.r.is_nan());
        assert_eq!((overflow.g, overflow.b), (0.0, 0.0));
        for (color, expected_theme, detail) in [
            (overflow, TerminalTheme::Dark, "OSC 11 background rgb(NaN, 0, 0)"),
            (
                RgbColor {
                    r: f64::INFINITY,
                    g: 0.0,
                    b: 0.0,
                },
                TerminalTheme::Light,
                "OSC 11 background rgb(Infinity, 0, 0)",
            ),
            (
                RgbColor {
                    r: f64::NEG_INFINITY,
                    g: 0.0,
                    b: 0.0,
                },
                TerminalTheme::Dark,
                "OSC 11 background rgb(-Infinity, 0, 0)",
            ),
            (
                RgbColor {
                    r: -1.5,
                    g: 254.5,
                    b: 1e30,
                },
                TerminalTheme::Light,
                "OSC 11 background rgb(-1.5, 254.5, 1e+30)",
            ),
            (
                RgbColor {
                    r: -0.0,
                    g: 0.5,
                    b: 255.75,
                },
                TerminalTheme::Dark,
                "OSC 11 background rgb(0, 0.5, 255.75)",
            ),
        ] {
            let query = Query {
                color: Some(color),
                error: false,
                color_scheme: None,
                queried_timeout: std::cell::Cell::new(0),
            };
            assert_eq!(
                detect_terminal_background_theme(&query, Duration::from_millis(100), &env(&[])),
                detection(expected_theme, ThemeDetectionSource::TerminalBackground, detail, true)
            );
        }
    }

    pub(super) fn assert_auto_theme_settings() {
        assert_eq!(
            get_theme_for_rgb_color(RgbColor { r: 8.0, g: 8.0, b: 8.0 }),
            TerminalTheme::Dark
        );
        assert_eq!(
            get_theme_for_rgb_color(RgbColor {
                r: 250.0,
                g: 250.0,
                b: 250.0
            }),
            TerminalTheme::Light
        );

        assert_eq!(
            parse_auto_theme_setting(Some(&JsString::from("light/dark"))),
            Some(pi_coding_agent::modes::interactive::theme::AutoThemeSetting {
                light_theme: JsString::from("light"),
                dark_theme: JsString::from("dark"),
            })
        );
        assert_eq!(
            resolve_theme_setting(Some(&JsString::from("dark")), TerminalTheme::Light).as_ref(),
            Some(&JsString::from("dark"))
        );
        assert_eq!(
            resolve_theme_setting(Some(&JsString::from("light/dark")), TerminalTheme::Light).as_ref(),
            Some(&JsString::from("light"))
        );
        assert_eq!(
            resolve_theme_setting(Some(&JsString::from("light/dark")), TerminalTheme::Dark).as_ref(),
            Some(&JsString::from("dark"))
        );
        assert_eq!(
            resolve_theme_setting(Some(&JsString::from("light/dark/extra")), TerminalTheme::Dark),
            None
        );
    }
}

#[path = "theme/part_1.rs"]
mod part_1;

#[path = "theme/native_gap_cases.rs"]
mod native_gap_cases;
