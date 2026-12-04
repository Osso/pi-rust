//! `pi extensions` inventory output (`cli/list-extensions.ts`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::JsRegex;

use crate::core::extensions::ExtensionState;
use crate::core::extensions::types::Extension;
use crate::utils::paths::{node_basename, node_dirname};

const FIRST_PARTY_PREFIX: &str = "<first-party:";

struct ExtensionInventoryRow {
    path: JsString,
    scope: JsString,
    source: JsString,
    extension: JsString,
    commands: JsString,
    tools: JsString,
    handlers: JsString,
}

impl ExtensionInventoryRow {
    fn from_registration(registration: &ExtensionState) -> Self {
        let path = &registration.path;
        let (scope, source, extension) = if path.starts_with(FIRST_PARTY_PREFIX) && path.ends_with(">") {
            let name = path.slice(FIRST_PARTY_PREFIX.len(), path.len() - 1);
            ("runtime".into(), "built-in".into(), name)
        } else {
            let info = &registration.source_info;
            (
                info.scope.as_str().into(),
                info.source.clone(),
                file_extension_label(path),
            )
        };
        Self {
            path: path.clone(),
            scope,
            source,
            extension,
            commands: registration.commands.len().to_string().into(),
            tools: registration.tools.len().to_string().into(),
            handlers: registration.handlers.len().to_string().into(),
        }
    }

    fn cells(&self) -> [&JsString; 6] {
        [
            &self.scope,
            &self.source,
            &self.extension,
            &self.commands,
            &self.tools,
            &self.handlers,
        ]
    }
}

/// `formatExtensionInventory`.
pub fn format_extension_inventory(extensions: &[Extension]) -> JsString {
    if extensions.is_empty() {
        return "Loaded extensions: none".into();
    }

    let mut rows: Vec<ExtensionInventoryRow> = extensions
        .iter()
        .map(|extension| ExtensionInventoryRow::from_registration(&extension.read()))
        .collect();
    rows.sort_by(|left, right| locale_compare_utf16(left.path.units(), right.path.units()));
    disambiguate_extension_labels(&mut rows);

    let mut lines = vec![js_format!("Loaded extensions ({})", rows.len()), JsString::default()];
    lines.extend(super::format_table(
        headers().cells(),
        rows.iter().map(ExtensionInventoryRow::cells),
    ));
    JsString::join(lines, "\n")
}

/// `listExtensions` output including the trailing newline from `console.log`.
pub fn list_extensions(extensions: &[Extension]) -> JsString {
    format_extension_inventory(extensions) + "\n"
}

fn file_extension_label(path: &JsString) -> JsString {
    let file = node_basename(path);
    if !is_directory_index(&file) {
        return file;
    }
    let directory = node_basename(node_dirname(path));
    JsString::join([directory, JsString::from("/"), file], "")
}

fn is_directory_index(file: &JsString) -> bool {
    let Ok(file) = file.to_utf8() else {
        return false;
    };
    matches!(
        file.as_str(),
        "index.js" | "index.ts" | "index.cjs" | "index.cts" | "index.mjs" | "index.mts"
    )
}

fn extension_label_key(row: &ExtensionInventoryRow) -> (JsString, JsString, JsString) {
    (row.scope.clone(), row.source.clone(), row.extension.clone())
}

fn disambiguate_extension_labels(rows: &mut [ExtensionInventoryRow]) {
    let mut counts: BTreeMap<_, usize> = BTreeMap::new();
    for row in rows.iter() {
        *counts.entry(extension_label_key(row)).or_insert(0) += 1;
    }
    for row in rows {
        if counts[&extension_label_key(row)] > 1 {
            row.extension = std::mem::take(&mut row.path);
        }
        escape_inventory_label(&mut row.extension);
    }
}

fn escape_inventory_label(label: &mut JsString) {
    static AMBIGUOUS_BACKSLASHES: LazyLock<JsRegex> =
        LazyLock::new(|| JsRegex::new(r"\\+(?=[t\t])").expect("valid inventory label pattern"));
    if !label
        .units()
        .iter()
        .any(|&unit| unit == u16::from(b'\t') || unit == u16::from(b'\\'))
    {
        return;
    }
    *label = if std::path::MAIN_SEPARATOR == '\\' {
        label.replace("\t", r"\t")
    } else {
        AMBIGUOUS_BACKSLASHES
            .replace_all(std::mem::take(label), "$&$&")
            .replace("\t", r"\t")
    };
}

fn headers() -> ExtensionInventoryRow {
    ExtensionInventoryRow {
        path: JsString::default(),
        scope: "scope".into(),
        source: "source".into(),
        extension: "extension".into(),
        commands: "commands".into(),
        tools: "tools".into(),
        handlers: "handlers".into(),
    }
}
