//! `pi extensions` inventory output (`cli/list-extensions.ts`).

use std::collections::BTreeMap;

use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_tui::visible_width;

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

    let mut sorted: Vec<&Extension> = extensions.iter().collect();
    sorted.sort_by(|left, right| locale_compare_utf16(left.read().path.units(), right.read().path.units()));
    let mut rows: Vec<ExtensionInventoryRow> = sorted
        .into_iter()
        .map(|extension| {
            let registration = extension.read();
            ExtensionInventoryRow {
                path: registration.path.clone(),
                scope: scope_label(&registration),
                source: source_label(&registration),
                extension: extension_label(&registration),
                commands: registration.commands.len().to_string().into(),
                tools: registration.tools.len().to_string().into(),
                handlers: registration.handlers.len().to_string().into(),
            }
        })
        .collect();
    disambiguate_extension_labels(&mut rows);

    let mut lines = vec![js_format!("Loaded extensions ({})", rows.len()), JsString::default()];
    lines.extend(format_rows(&headers(), &rows));
    JsString::join(lines, "\n")
}

/// `listExtensions` output including the trailing newline from `console.log`.
pub fn list_extensions(extensions: &[Extension]) -> JsString {
    format_extension_inventory(extensions) + "\n"
}

fn is_first_party_path(path: &JsString) -> bool {
    path.starts_with(FIRST_PARTY_PREFIX) && path.ends_with(">")
}

fn extension_label(extension: &ExtensionState) -> JsString {
    if is_first_party_path(&extension.path) {
        return extension.path.slice(FIRST_PARTY_PREFIX.len(), extension.path.len() - 1);
    }
    let file = node_basename(&extension.path);
    if !is_directory_index(&file) {
        return file;
    }
    let directory = node_basename(node_dirname(&extension.path));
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
        if matches!(counts.get(&extension_label_key(row)), Some(count) if *count > 1) {
            row.extension = row.path.clone();
        }
    }
}

fn scope_label(extension: &ExtensionState) -> JsString {
    if is_first_party_path(&extension.path) {
        return "runtime".into();
    }
    extension.source_info.scope.as_str().into()
}

fn source_label(extension: &ExtensionState) -> JsString {
    if is_first_party_path(&extension.path) {
        return "built-in".into();
    }
    extension.source_info.source.clone()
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

fn format_rows(headers: &ExtensionInventoryRow, rows: &[ExtensionInventoryRow]) -> Vec<JsString> {
    let mut widths = headers.cells().map(|cell| visible_width(cell));
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row.cells()) {
            *width = (*width).max(visible_width(cell));
        }
    }

    let rule = widths.map(|width| JsString::from("-".repeat(width)));
    let mut lines = vec![
        join_cells(headers.cells(), &widths),
        join_cells(rule.each_ref(), &widths),
    ];
    lines.extend(rows.iter().map(|row| join_cells(row.cells(), &widths).trim_end()));
    lines.into_iter().map(|line| line.trim_end()).collect()
}

fn pad(value: &JsString, width: usize) -> JsString {
    let padding = width - visible_width(value);
    value.clone() + " ".repeat(padding)
}

fn join_cells(cells: [&JsString; 6], widths: &[usize; 6]) -> JsString {
    JsString::join(cells.iter().zip(widths).map(|(cell, width)| pad(cell, *width)), "  ")
}
