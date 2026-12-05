use pi_coding_agent::modes::interactive::theme::{self, ColorMode, ThemeColor};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use std::sync::Arc;

#[test]
fn theme_file_keeps_raw_name_path_and_variable_references() {
    for raw in [
        JsString::from_utf16(vec![0xd800]),
        JsString::from_utf16(vec![0xdc00]),
        JsString::from("😀"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = JsString::from(directory.path().display().to_string()) + "/" + &raw + ".json";
        let mut json = parse_lossless(include_str!("../theme/dark.json")).unwrap();
        json["name"] = JsValue::String(raw.clone());
        json["vars"]
            .as_object_mut()
            .unwrap()
            .insert(raw.clone(), JsValue::String("#123456".into()));
        json["colors"]["accent"] = JsValue::String(raw.clone());
        std::fs::write(encode_node_utf8(&path), stringify_lossless(&json)).unwrap();
        let loaded = theme::load_theme_from_path(&path, Some(ColorMode::Truecolor)).unwrap();
        assert_eq!(loaded.name.as_ref(), Some(&raw));
        assert_eq!(loaded.source_path.as_ref(), Some(&path));
        assert_eq!(
            loaded.fg(ThemeColor::Accent, &raw),
            JsString::from("\x1b[38;2;18;52;86m") + &raw + "\x1b[39m"
        );
        let loaded = Arc::new(loaded);
        theme::set_registered_themes(vec![Arc::clone(&loaded)]).unwrap();
        assert!(Arc::ptr_eq(&theme::get_theme_by_name(&raw).unwrap(), &loaded));
        assert!(theme::set_theme(&raw, false).unwrap().success);
        json["colors"]["accent"] = JsValue::String(raw.clone() + "missing");
        std::fs::write(encode_node_utf8(&path), stringify_lossless(&json)).unwrap();
        let error = theme::load_theme_from_path(&path, Some(ColorMode::Truecolor)).unwrap_err();
        assert_eq!(
            error.message(),
            JsString::from("Variable reference not found: ") + &raw + "missing"
        );
    }
}
