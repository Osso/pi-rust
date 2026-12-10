use super::*;

/// `getDirectoryCompletions`: directories under `prefix` resolved against `cwd`.
pub(crate) fn get_directory_completions(prefix: &JsString, cwd: &JsString) -> Vec<AutocompleteItem> {
    let quoted = prefix.starts_with('"');
    let raw_prefix = if quoted {
        prefix.slice(1, prefix.len())
    } else {
        prefix.clone()
    };
    let normalized_prefix = raw_prefix.replace(std::path::MAIN_SEPARATOR, "/");
    if let Some(item) = directory_root_completion(&normalized_prefix, quoted) {
        return vec![item];
    }
    let ends_with_slash = normalized_prefix.ends_with('/');
    let typed_dir = if ends_with_slash {
        normalized_prefix.clone()
    } else {
        pi_tui::autocomplete::posix_dirname(&normalized_prefix)
    };
    let typed_name = if ends_with_slash || normalized_prefix.is_empty() {
        JsString::default()
    } else {
        pi_tui::autocomplete::posix_basename(&normalized_prefix)
    };
    let display_dir = if typed_dir == "." {
        JsString::default()
    } else {
        typed_dir
    };
    let search_dir = if display_dir.is_empty() {
        &JsString::from(".")
    } else {
        &display_dir
    };
    complete_directories(search_dir, cwd, &typed_name, &display_dir, quoted)
}

fn complete_directories(
    search_dir: &JsString,
    cwd: &JsString,
    typed_name: &JsString,
    display_dir: &JsString,
    quoted: bool,
) -> Vec<AutocompleteItem> {
    let Ok(search_dir) = resolve_path(search_dir, cwd, &PathInputOptions::default()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(encode_node_utf8(&search_dir)) else {
        return Vec::new();
    };
    let typed_name_lower = typed_name.to_lowercase();
    let mut names: Vec<JsString> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|file_type| file_type.is_dir()))
        .map(|entry| JsString::from(entry.file_name().to_string_lossy().as_ref()))
        .filter(|name| name.to_lowercase().starts_with(&typed_name_lower))
        .collect();
    names.sort_by(|a, b| pi_js_compat::collator::locale_compare_utf16(a.units(), b.units()));
    names
        .iter()
        .map(|name| directory_completion_item(name, display_dir, quoted))
        .collect()
}

fn directory_root_completion(normalized_prefix: &JsString, quoted: bool) -> Option<AutocompleteItem> {
    let root: JsString = match normalized_prefix.to_utf8().ok()?.as_str() {
        "~" => "~/".into(),
        ".." => "../".into(),
        "." => "./".into(),
        _ => return None,
    };
    Some(directory_completion_value(&root, quoted, &root))
}

fn directory_completion_item(entry_name: &JsString, display_dir: &JsString, quoted: bool) -> AutocompleteItem {
    let display_path = join_display_directory(display_dir, entry_name);
    directory_completion_value(&display_path, quoted, &js_format!("{}/", entry_name))
}

fn directory_completion_value(display_path: &JsString, quoted: bool, label: &JsString) -> AutocompleteItem {
    let needs_quote = quoted
        || display_path
            .units()
            .iter()
            .any(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit));
    let escaped_path = display_path.replace('"', "\\\"");
    let value = if needs_quote {
        js_format!("\"{}\"", escaped_path)
    } else {
        display_path.to_owned()
    };
    AutocompleteItem {
        value,
        label: label.to_owned(),
        description: None,
    }
}

fn join_display_directory(display_dir: &JsString, entry_name: &JsString) -> JsString {
    if display_dir == "/" {
        return js_format!("/{}/", entry_name);
    }
    if display_dir.ends_with('/') {
        return js_format!("{}{}/", display_dir, entry_name);
    }
    if display_dir.is_empty() {
        js_format!("{}/", entry_name)
    } else {
        js_format!("{}/{}/", display_dir, entry_name)
    }
}

pub(super) fn model_argument_completions(models: &[Model], prefix: &JsString) -> Option<Vec<AutocompleteItem>> {
    if models.is_empty() {
        return None;
    }
    let items: Vec<ModelSearchItem> = models
        .iter()
        .map(|model| ModelSearchItem {
            id: model.id.clone(),
            provider: model.provider.clone(),
            name: Some(model.name.clone()),
        })
        .collect();
    let filtered = search_models(&items, prefix, std::clone::Clone::clone);
    if filtered.is_empty() {
        return None;
    }
    Some(
        filtered
            .iter()
            .map(|item| AutocompleteItem {
                value: js_format!("{}/{}", item.provider, item.id),
                label: (item.id.clone()).into(),
                description: Some((item.provider.clone()).into()),
            })
            .collect(),
    )
}

pub(super) fn autocomplete_item_from_value(value: &pi_js_compat::js_json::JsValue) -> Option<AutocompleteItem> {
    let object = value.as_object()?;
    let item_value = object.get("value")?.as_string()?;
    let label = object
        .get("label")
        .and_then(pi_js_compat::js_json::JsValue::as_string)
        .unwrap_or(item_value);
    Some(AutocompleteItem {
        value: item_value.to_owned(),
        label: label.to_owned(),
        description: object
            .get("description")
            .and_then(pi_js_compat::js_json::JsValue::as_string)
            .cloned(),
    })
}

/// Shell-quote a value the way the source resume hint does.
pub(crate) fn quote_if_needed(value: &JsString) -> JsString {
    let safe = !value.is_empty()
        && !value.units().iter().any(|unit| {
            !((*unit <= 0x7f && (*unit as u8).is_ascii_alphanumeric())
                || JsString::from("_-./~:@").units().contains(unit))
        });
    if safe {
        return value.to_owned();
    }
    js_format!("'{}'", value.replace('\'', "'\\''"))
}
/// Drive the editor's due autocomplete request without keeping a RefCell borrow while waiting.
pub(super) async fn drive_autocomplete(editor: Rc<RefCell<dyn EditorComponent>>) {
    let now = Instant::now();
    let deadline = editor.borrow().next_autocomplete_poll_at(now);
    let Some(deadline) = deadline else {
        return std::future::pending().await;
    };
    if deadline > now {
        tokio::time::sleep_until(deadline.into()).await;
    }
    std::future::poll_fn(|cx| editor.borrow_mut().poll_autocomplete_request(cx)).await;
}
