use crate::shared_oracle as oracle;
use pi_coding_agent::modes::interactive::theme::{self, REQUIRED_COLORS, ThemeColor};
use pi_js_compat::{js_json::JsString, process_env};
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

fn palette(name: &str, index: u32) -> Value {
    let colors: serde_json::Map<_, _> = REQUIRED_COLORS
        .iter()
        .map(|key| ((*key).to_owned(), json!(index)))
        .collect();
    json!({"name":name,"colors":colors})
}

#[tokio::test(flavor = "current_thread")]
async fn registered_theme_watcher_uses_source_path_not_name_path() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let package = root.path().join("package");
            let agent = root.path().join("agent");
            let theme_dir = package.join("theme");
            let custom_dir = agent.join("themes");
            let source_dir = custom_dir.join("registered");
            std::fs::create_dir_all(&theme_dir).unwrap();
            std::fs::create_dir_all(&source_dir).unwrap();

            for name in ["dark.json", "light.json"] {
                std::fs::copy(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("theme")
                        .join(name),
                    theme_dir.join(name),
                )
                .unwrap();
            }

            let source_path = source_dir.join("from-source.json");
            let named_path = custom_dir.join("watch.json");
            let source_theme = palette("watch", 1);
            let named_theme = palette("watch", 9);
            std::fs::write(&source_path, serde_json::to_vec(&source_theme).unwrap()).unwrap();
            std::fs::write(&named_path, serde_json::to_vec(&named_theme).unwrap()).unwrap();

            process_env::set("PI_PACKAGE_DIR", package.to_str().unwrap());
            process_env::set("PI_CODING_AGENT_DIR", agent.to_str().unwrap());
            process_env::set("FORCE_COLOR", "1");
            theme::stop_theme_watcher();
            theme::set_registered_themes(vec![]).unwrap();
            let registered = theme::load_theme_from_path(&JsString::from(source_path.to_str().unwrap()), None).unwrap();
            theme::set_registered_themes(vec![Arc::new(registered)]).unwrap();

            let callbacks = Rc::new(RefCell::new(Vec::<String>::new()));
            let recorded_callbacks = Rc::clone(&callbacks);
            theme::on_theme_change(Rc::new(move || {
                recorded_callbacks
                    .borrow_mut()
                    .push(theme::current_theme().get_fg_ansi(ThemeColor::Accent).to_owned());
            }));
            theme::set_theme(&"watch".into(), true).unwrap();

            let snapshot = || {
                let current = theme::current_theme();
                json!({
                    "callbacks": callbacks.borrow().clone(),
                    "name": current.name,
                    "accent": current.get_fg_ansi(ThemeColor::Accent),
                    "registered": theme::get_theme_by_name(&"watch".into())
                        .map(|theme| theme.get_fg_ansi(ThemeColor::Accent).to_owned()),
                })
            };
            let mut frames = vec![snapshot()];

            let source_update = palette("watch", 2);
            std::fs::write(&source_path, serde_json::to_vec(&source_update).unwrap()).unwrap();
            tokio::time::sleep(Duration::from_millis(350)).await;
            frames.push(snapshot());

            let named_update = palette("watch", 3);
            std::fs::write(&named_path, serde_json::to_vec(&named_update).unwrap()).unwrap();
            tokio::time::sleep(Duration::from_millis(350)).await;
            frames.push(snapshot());
            theme::stop_theme_watcher();

            let mut setup = serde_json::Map::new();
            setup.insert(
                theme_dir.join("dark.json").display().to_string(),
                serde_json::from_slice(&std::fs::read(theme_dir.join("dark.json")).unwrap()).unwrap(),
            );
            setup.insert(
                theme_dir.join("light.json").display().to_string(),
                serde_json::from_slice(&std::fs::read(theme_dir.join("light.json")).unwrap()).unwrap(),
            );
            setup.insert(source_path.display().to_string(), source_theme);
            setup.insert(named_path.display().to_string(), named_theme);

            let mut source = oracle::TsOracle::spawn_with_environment(
                "theme-sourcepath-watcher-oracle.mts",
                "packages/coding-agent/src/modes/interactive/theme/theme.ts",
                &[
                    ("PI_PACKAGE_DIR", package.as_os_str().to_owned()),
                    ("PI_CODING_AGENT_DIR", agent.as_os_str().to_owned()),
                    ("FORCE_COLOR", "1".into()),
                ],
            );
            let expected: Value = source.request(&json!({
                "id": 1,
                "setup": setup,
                "sourcePath": source_path,
                "namedPath": named_path,
                "sourceUpdate": source_update,
                "namedUpdate": named_update,
            }));
            assert_eq!(expected["ok"], true, "oracle failed: {expected}");
            assert_eq!(json!(frames), expected["output"]);

            process_env::clear();
        })
        .await;
}

#[path = "support/oracle.rs"]
pub mod shared_oracle;
