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

fn fixture_package_dir() -> TempDir {
    let directory = tempfile::tempdir().expect("package fixture dir");
    fs::create_dir(directory.path().join("theme")).expect("theme dir");
    for name in ["dark.json", "light.json"] {
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("theme").join(name),
            directory.path().join("theme").join(name),
        )
        .expect("copy built-in theme");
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
fn detects_terminal_background_and_theme_settings() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_detection_probe", package.path(), agent.path(), &[]);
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

#[test]
fn resolves_theme_export_colors() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let dark: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json")).unwrap(),
    )
    .unwrap();
    let mut vars = dark["vars"].clone();
    vars["pageBgVar"] = serde_json::json!("#112233");
    vars["pageBgAlias"] = serde_json::json!("pageBgVar");
    vars["infoBgVar"] = serde_json::json!("#445566");
    vars["cardBgVar"] = serde_json::json!("#223344");
    let mut custom = dark.clone();
    custom["name"] = serde_json::json!("custom-export-vars");
    custom["vars"] = vars;
    custom["export"] = serde_json::json!({
        "pageBg": "pageBgAlias",
        "cardBg": "cardBgVar",
        "infoBg": "infoBgVar",
    });
    fs::write(
        agent.path().join("themes/custom-export-vars.json"),
        serde_json::to_string(&custom).unwrap(),
    )
    .unwrap();

    let mut recursive_vars = dark["vars"].clone();
    recursive_vars["deepPageBg"] = serde_json::json!("#abcdef");
    recursive_vars["pageBgAlias"] = serde_json::json!("deepPageBg");
    recursive_vars["cardBgAnsi"] = serde_json::json!(24);
    let mut recursive = dark.clone();
    recursive["name"] = serde_json::json!("custom-export-recursive");
    recursive["vars"] = recursive_vars;
    recursive["export"] = serde_json::json!({
        "pageBg": "pageBgAlias",
        "cardBg": "cardBgAnsi",
        "infoBg": "",
    });
    fs::write(
        agent.path().join("themes/custom-export-recursive.json"),
        serde_json::to_string(&recursive).unwrap(),
    )
    .unwrap();

    run_theme_probe("theme_export_probe", package.path(), agent.path(), &[]);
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
fn invalid_builtin_color_index_matches_frozen_error() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let theme_path = package.path().join("theme/dark.json");
    let mut dark: serde_json::Value = serde_json::from_slice(&fs::read(&theme_path).unwrap()).unwrap();
    dark["colors"]["accent"] = serde_json::json!(-1);
    dark["export"] = serde_json::json!({"pageBg": -1, "cardBg": 24});
    fs::write(&theme_path, serde_json::to_vec(&dark).unwrap()).unwrap();

    run_theme_probe("theme_invalid_builtin_color_probe", package.path(), agent.path(), &[]);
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
fn lists_themes_by_content_name() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let dark: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json")).unwrap(),
    )
    .unwrap();
    let mut custom = dark.clone();
    custom["name"] = serde_json::json!("bar");
    let theme_path = agent.path().join("themes/foo.json");
    fs::write(&theme_path, serde_json::to_string(&custom).unwrap()).unwrap();
    fs::write(agent.path().join("themes/broken.json"), "{ not json").unwrap();

    let output_path = agent.path().join("available.json");
    run_theme_probe(
        "theme_picker_probe",
        package.path(),
        agent.path(),
        &[("THEME_PROBE_OUT", output_path.as_os_str().to_owned())],
    );
    let available = read_json_file(&output_path);
    let names: Vec<&str> = available["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(names, ["bar", "dark", "light"]);
    assert!(!names.contains(&"foo"));
    let with_paths = available["withPaths"].as_array().unwrap();
    assert!(with_paths.contains(&serde_json::json!({"name": "bar", "path": theme_path})));
    assert!(!with_paths.iter().any(|entry| entry["name"] == "foo"));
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
fn loads_color_modes_and_global_theme_state() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_global_probe", package.path(), agent.path(), &[]);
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
fn resolves_theme_colors_in_key_order() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let output_path = agent.path().join("resolved.json");
    run_theme_probe(
        "theme_resolved_probe",
        package.path(),
        agent.path(),
        &[("THEME_PROBE_OUT", output_path.as_os_str().to_owned())],
    );
    let resolved = read_json_file(&output_path);
    let pairs = resolved["dark"].as_array().unwrap();
    let first = pairs[0].as_array().unwrap();
    assert_eq!(first[0], "accent");
    assert_eq!(first[1], "#8abeb7");
    let find = |key: &str| {
        pairs
            .iter()
            .find(|pair| pair.as_array().unwrap()[0] == key)
            .map(|pair| pair.as_array().unwrap()[1].as_str().unwrap().to_owned())
    };
    assert_eq!(find("thinkingMax"), None);
    assert_eq!(find("scrollbarThumb"), None);
    assert_eq!(find("searchMatchBg"), None);
    assert_eq!(find("searchMatchText"), None);
    assert_eq!(find("bashMode").as_deref(), Some("#b5bd68"));
    assert_eq!(pairs.len(), 51);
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
fn validates_theme_json_and_names() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_validation_probe", package.path(), agent.path(), &[]);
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

    let mut missing_var = dark.clone();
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
fn maps_file_paths_to_languages() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_language_probe", package.path(), agent.path(), &[]);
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
fn unscoped_highlight_uses_theme_text_color() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_unscoped_highlight_probe", package.path(), agent.path(), &[]);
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
fn missing_builtin_themes_return_errors() {
    let package = tempfile::tempdir().expect("package fixture dir");
    let agent = fixture_agent_dir();
    run_theme_probe("theme_missing_builtin_probe", package.path(), agent.path(), &[]);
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

mod native_gap_cases {
    use super::*;
    use pi_coding_agent::modes::interactive::theme::{self, ColorMode, ColorValue, Theme, ThemeBg, ThemeColor};
    use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

    fn direct_theme(name: Option<&str>, color: ColorValue, mode: ColorMode) -> Theme {
        Theme::new(
            &[("accent".into(), color.clone())],
            &[("selectedBg".into(), color)],
            mode,
            name.map(Into::into),
            None,
        )
        .unwrap()
    }

    #[test]
    fn direct_numeric_indices_preserve_number_format() {
        for mode in [ColorMode::Truecolor, ColorMode::Color256] {
            for (index, expected) in [
                (-0.0, "0"),
                (1.5, "1.5"),
                (-2.75, "-2.75"),
                (1e30, "1e+30"),
                (f64::NAN, "NaN"),
                (f64::INFINITY, "Infinity"),
                (f64::NEG_INFINITY, "-Infinity"),
            ] {
                let theme = direct_theme(None, ColorValue::Index(index), mode);
                assert_eq!(theme.get_fg_ansi(ThemeColor::Accent), format!("\x1b[38;5;{expected}m"));
                assert_eq!(theme.get_bg_ansi(ThemeBg::SelectedBg), format!("\x1b[48;5;{expected}m"));
            }
        }
    }

    #[test]
    fn registration_preserves_earlier_inserts_and_duplicate_slots() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        run_theme_probe(
            "native_gap_cases::registration_probe",
            package.path(),
            agent.path(),
            &[],
        );
    }

    #[test]
    #[ignore = "child process probe"]
    fn registration_probe() {
        if !env_probe::in_probe() {
            return;
        }
        let build = |name, index| Arc::new(direct_theme(Some(name), ColorValue::Index(index), ColorMode::Color256));
        theme::set_registered_themes(vec![build("old", 1.0)]).unwrap();
        assert!(
            theme::set_registered_themes(vec![build("first", 2.0), build("bad/name", 3.0), build("last", 4.0)])
                .is_err()
        );
        assert!(theme::get_theme_by_name(&"old".into()).is_none());
        assert!(theme::get_theme_by_name(&"last".into()).is_none());
        assert_eq!(
            theme::get_theme_by_name(&"first".into())
                .unwrap()
                .get_fg_ansi(ThemeColor::Accent),
            "\x1b[38;5;2m"
        );
        theme::set_registered_themes(vec![build("é", 1.0), build("é", 2.0), build("é", 3.0)]).unwrap();
        let names = theme::get_available_themes().unwrap();
        assert_eq!(names, ["dark", "é", "é", "light"].map(JsString::from));
        assert_eq!(
            theme::get_theme_by_name(&"é".into())
                .unwrap()
                .get_fg_ansi(ThemeColor::Accent),
            "\x1b[38;5;3m"
        );
    }

    #[test]
    fn set_theme_callback_error_returns_raw_message_and_activates_dark() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        run_theme_probe(
            "native_gap_cases::callback_error_probe",
            package.path(),
            agent.path(),
            &[],
        );
    }

    #[test]
    #[ignore = "child process probe"]
    fn callback_error_probe() {
        if !env_probe::in_probe() {
            return;
        }
        use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
        let message = JsString::from_utf16(vec![98, 97, 100, 0xd800]);
        let thrown_message = message.clone();
        theme::on_theme_change(Rc::new(move || {
            std::panic::panic_any(NativeNodeError::from_constructor(
                NativeErrorClass::TypeError,
                thrown_message.clone(),
            ))
        }));
        let result = theme::set_theme(&"light".into(), false).unwrap();
        assert!(!result.success);
        assert_eq!(result.error, Some(message));
        assert_eq!(theme::current_theme().name, Some("dark".into()));
    }

    #[test]
    fn failed_highlighter_returns_raw_lines_or_markdown_styled_lines() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        run_theme_probe("native_gap_cases::highlighter_probe", package.path(), agent.path(), &[]);
    }

    #[test]
    #[ignore = "child process probe"]
    fn highlighter_probe() {
        if !env_probe::in_probe() {
            return;
        }
        let sparse = Theme::new(
            &[("mdCodeBlock".into(), ColorValue::Index(7.0))],
            &[],
            ColorMode::Color256,
            None,
            None,
        )
        .unwrap();
        theme::set_theme_instance(Arc::new(sparse));
        let code = "const x = 1;\nconst y = 2;".into();
        let lang = "javascript".into();
        assert_eq!(
            theme::highlight_code(&code, Some(&lang)).unwrap(),
            ["const x = 1;", "const y = 2;"].map(JsString::from)
        );
        assert_eq!(
            theme::get_markdown_theme().highlight_code(&code, Some(&lang)).unwrap(),
            ["\x1b[38;5;7mconst x = 1;\x1b[39m", "\x1b[38;5;7mconst y = 2;\x1b[39m"].map(JsString::from)
        );
    }

    fn write_palette(path: &Path, name: &str, index: u32) {
        use serde_json::{Map, json};
        let colors: Map<_, _> = theme::REQUIRED_COLORS
            .iter()
            .map(|name| ((*name).to_owned(), json!(index)))
            .collect();
        fs::write(
            path,
            serde_json::to_vec(&json!({"name": name, "colors": colors})).unwrap(),
        )
        .unwrap();
    }

    async fn settle_watch_events() {
        tokio::time::sleep(Duration::from_millis(350)).await;
    }

    fn record_reload_colors() -> Rc<RefCell<Vec<String>>> {
        let updates = Rc::new(RefCell::new(Vec::new()));
        let record = updates.clone();
        theme::on_theme_change(Rc::new(move || {
            record
                .borrow_mut()
                .push(theme::current_theme().get_fg_ansi(ThemeColor::Accent).to_owned())
        }));
        updates
    }

    #[test]
    fn real_custom_watcher_debounces_and_retains_last_valid_theme() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        run_theme_probe(
            "native_gap_cases::watcher_reload_probe",
            package.path(),
            agent.path(),
            &[],
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "child process probe"]
    async fn watcher_reload_probe() {
        if !env_probe::in_probe() {
            return;
        }
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap()).join("themes");
                let watched = directory.join("watch.json");
                let sibling = directory.join("other.json");
                write_palette(&watched, "watch", 1);
                write_palette(&sibling, "other", 1);
                let updates = record_reload_colors();
                theme::init_theme(Some(&"watch".into()), true).unwrap();
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;1m");
                write_palette(&watched, "renamed", 2);
                tokio::time::sleep(Duration::from_millis(40)).await;
                assert!(updates.borrow().is_empty());
                write_palette(&watched, "renamed", 3);
                settle_watch_events().await;
                assert_eq!(*updates.borrow(), ["\x1b[38;5;3m"]);
                assert_eq!(theme::current_theme().name, Some("renamed".into()));
                assert_eq!(
                    theme::get_theme_by_name(&"watch".into())
                        .unwrap()
                        .get_fg_ansi(ThemeColor::Accent),
                    "\x1b[38;5;3m"
                );
                write_palette(&sibling, "other", 4);
                settle_watch_events().await;
                assert_eq!(*updates.borrow(), ["\x1b[38;5;3m"]);
                fs::write(&watched, "{").unwrap();
                settle_watch_events().await;
                assert_eq!(*updates.borrow(), ["\x1b[38;5;3m"]);
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;3m");
                let replacement = directory.join("replacement.json");
                write_palette(&replacement, "renamed", 5);
                fs::rename(&replacement, &watched).unwrap();
                settle_watch_events().await;
                assert_eq!(*updates.borrow(), ["\x1b[38;5;3m", "\x1b[38;5;5m"]);
                fs::remove_file(&watched).unwrap();
                settle_watch_events().await;
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;5m");
                assert_eq!(updates.borrow().len(), 2);
                write_palette(&watched, "renamed", 6);
                settle_watch_events().await;
                assert_eq!(*updates.borrow(), ["\x1b[38;5;3m", "\x1b[38;5;5m", "\x1b[38;5;6m"]);
                theme::stop_theme_watcher();
            })
            .await;
    }

    #[test]
    fn reloads_theme_for_filename_less_watch_event() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        let library = agent.path().join("theme-event.so");
        let compiled = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/theme_filename_less_event.c"))
            .arg("-ldl")
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let result = run_theme_probe(
            "native_gap_cases::filename_less_watch_probe",
            package.path(),
            agent.path(),
            &[("LD_PRELOAD", library.into_os_string())],
        );
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("theme fixture: filename-less event"),
            "fixture did not inject an event: {stderr}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "child process probe"]
    async fn filename_less_watch_probe() {
        if !env_probe::in_probe() {
            return;
        }
        tokio::task::LocalSet::new()
            .run_until(async {
                let watched = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap()).join("themes/watch.json");
                write_palette(&watched, "watch", 1);
                let updates = record_reload_colors();
                theme::init_theme(Some(&"watch".into()), true).unwrap();
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;1m");
                write_palette(&watched, "watch", 7);
                tokio::time::timeout(Duration::from_secs(2), async {
                    while updates.borrow().is_empty() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("pathless event reload");
                theme::stop_theme_watcher();
                assert_eq!(*updates.borrow(), ["\x1b[38;5;7m"]);
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;7m");
            })
            .await;
    }

    #[test]
    fn stop_or_switch_cancels_pending_watcher_reload() {
        let package = fixture_package_dir();
        let agent = fixture_agent_dir();
        run_theme_probe(
            "native_gap_cases::watcher_cancel_probe",
            package.path(),
            agent.path(),
            &[],
        );
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "child process probe"]
    async fn watcher_cancel_probe() {
        if !env_probe::in_probe() {
            return;
        }
        tokio::task::LocalSet::new()
            .run_until(async {
                let watched = PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap()).join("themes/watch.json");
                write_palette(&watched, "watch", 1);
                let updates = record_reload_colors();
                theme::init_theme(Some(&"watch".into()), true).unwrap();
                write_palette(&watched, "watch", 2);
                tokio::time::sleep(Duration::from_millis(40)).await;
                theme::stop_theme_watcher();
                settle_watch_events().await;
                assert!(updates.borrow().is_empty());
                assert_eq!(theme::current_theme().get_fg_ansi(ThemeColor::Accent), "\x1b[38;5;1m");
                theme::set_theme(&"watch".into(), true).unwrap();
                assert_eq!(*updates.borrow(), ["\x1b[38;5;2m"]);
                write_palette(&watched, "watch", 3);
                tokio::time::sleep(Duration::from_millis(40)).await;
                theme::set_theme(&"dark".into(), true).unwrap();
                settle_watch_events().await;
                assert_eq!(updates.borrow().len(), 2);
                assert_eq!(theme::current_theme().name, Some("dark".into()));
            })
            .await;
    }
}
