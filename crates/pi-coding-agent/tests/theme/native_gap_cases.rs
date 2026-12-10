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
        theme::set_registered_themes(vec![build("first", 2.0), build("bad/name", 3.0), build("last", 4.0)]).is_err()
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
