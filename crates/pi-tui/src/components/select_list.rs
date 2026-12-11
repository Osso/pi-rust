//! Ported from `packages/tui/src/components/select-list.ts`.
//!
//! A scrolling single-column selection list with an aligned description column
//! and configurable primary-column truncation.

use pi_js_compat::js_json::JsString;
use pi_js_compat::unicode::{CARRIAGE_RETURN, LINE_FEED, SPACE};
use std::rc::Rc;

use super::text::StyleFn;
use crate::keybindings::get_keybindings;
use crate::tui::Component;
use crate::utils::{truncate_to_width_with, visible_width};

const DEFAULT_PRIMARY_COLUMN_WIDTH: usize = 32;
const PRIMARY_COLUMN_GAP: usize = 2;
const MIN_DESCRIPTION_WIDTH: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
    pub value: JsString,
    pub label: JsString,
    pub description: Option<JsString>,
}

impl SelectItem {
    pub fn new(value: impl Into<JsString>, label: impl Into<JsString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: None,
        }
    }

    pub fn with_description(mut self, description: impl Into<JsString>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// Styling callbacks for a [`SelectList`].
#[derive(Clone)]
pub struct SelectListTheme {
    pub selected_prefix: StyleFn,
    pub selected_text: StyleFn,
    pub description: StyleFn,
    pub scroll_info: StyleFn,
    pub no_match: StyleFn,
}

impl SelectListTheme {
    /// Identity theme used by tests and unstyled callers.
    pub fn plain() -> Self {
        Self {
            selected_prefix: identity(),
            selected_text: identity(),
            description: identity(),
            scroll_info: identity(),
            no_match: identity(),
        }
    }
}

fn identity() -> StyleFn {
    Rc::new(|text: &JsString| text.clone())
}

/// Context passed to a custom primary-column truncator.
pub struct SelectListTruncatePrimaryContext<'a> {
    pub text: &'a JsString,
    pub max_width: i64,
    pub column_width: i64,
    pub item: &'a SelectItem,
    pub is_selected: bool,
}

pub type TruncatePrimaryFn = Rc<dyn Fn(&SelectListTruncatePrimaryContext<'_>) -> JsString>;

#[derive(Clone, Default)]
pub struct SelectListLayoutOptions {
    pub min_primary_column_width: Option<usize>,
    pub max_primary_column_width: Option<usize>,
    pub truncate_primary: Option<TruncatePrimaryFn>,
}

pub type SelectItemCallback = Rc<dyn Fn(&SelectItem)>;

pub struct SelectList {
    items: Vec<SelectItem>,
    filtered_indices: Vec<usize>,
    selected_index: usize,
    max_visible: usize,
    theme: SelectListTheme,
    layout: SelectListLayoutOptions,
    pub on_select: Option<SelectItemCallback>,
    pub on_cancel: Option<Rc<dyn Fn()>>,
    pub on_selection_change: Option<SelectItemCallback>,
}

impl SelectList {
    pub fn new(
        items: Vec<SelectItem>,
        max_visible: usize,
        theme: SelectListTheme,
        layout: SelectListLayoutOptions,
    ) -> Self {
        Self {
            filtered_indices: (0..items.len()).collect(),
            items,
            selected_index: 0,
            max_visible,
            theme,
            layout,
            on_select: None,
            on_cancel: None,
            on_selection_change: None,
        }
    }

    pub fn set_filter(&mut self, filter: impl Into<JsString>) {
        let filter = filter.into().to_lowercase();
        self.filtered_indices = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.value.to_lowercase().starts_with(&filter))
            .map(|(index, _)| index)
            .collect();
        self.selected_index = 0;
    }

    pub fn set_selected_index(&mut self, index: isize) {
        let max_index = self.filtered_indices.len() as isize - 1;
        self.selected_index = index.clamp(0, max_index.max(0)) as usize;
    }

    pub fn get_selected_item(&self) -> Option<&SelectItem> {
        self.filtered_indices
            .get(self.selected_index)
            .map(|&index| &self.items[index])
    }

    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn get_display_value(item: &SelectItem) -> JsString {
        let label = if item.label.is_empty() {
            &item.value
        } else {
            &item.label
        };
        normalize_to_single_line(label)
    }

    fn get_primary_column_bounds(&self) -> (usize, usize) {
        let raw_min = self
            .layout
            .min_primary_column_width
            .or(self.layout.max_primary_column_width)
            .unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH);
        let raw_max = self
            .layout
            .max_primary_column_width
            .or(self.layout.min_primary_column_width)
            .unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH);
        (raw_min.min(raw_max).max(1), raw_max.max(raw_min).max(1))
    }

    fn get_primary_column_width(&self) -> usize {
        let (min, max) = self.get_primary_column_bounds();
        if min == max {
            return min;
        }
        let widest = self
            .filtered_indices
            .iter()
            .map(|&index| visible_width(Self::get_display_value(&self.items[index])) + PRIMARY_COLUMN_GAP)
            .max()
            .unwrap_or(0);
        widest.clamp(min, max)
    }

    fn truncate_primary(&self, item: &SelectItem, is_selected: bool, max_width: i64, column_width: i64) -> JsString {
        let render_width = max_width.max(0) as usize;
        let display_value = Self::get_display_value(item);
        let truncated = match &self.layout.truncate_primary {
            Some(truncate_primary) => truncate_primary(&SelectListTruncatePrimaryContext {
                text: &display_value,
                max_width,
                column_width,
                item,
                is_selected,
            }),
            None => truncate_to_width_with(&display_value, render_width, "", false),
        };
        truncate_to_width_with(&truncated, render_width, "", false)
    }

    fn render_item(
        &self,
        item: &SelectItem,
        is_selected: bool,
        width: usize,
        description_single_line: Option<&JsString>,
        primary_column_width: usize,
    ) -> JsString {
        let prefix = if is_selected { "→ " } else { "  " };
        let prefix_width = visible_width(prefix);

        if let Some(description) = description_single_line.filter(|text| !text.is_empty())
            && width > 40
        {
            let (truncated_value, spacing, remaining_width) =
                self.primary_column(item, is_selected, width, primary_column_width);
            if remaining_width > MIN_DESCRIPTION_WIDTH {
                let truncated_desc = truncate_to_width_with(description, remaining_width, "", false);
                if is_selected {
                    return (self.theme.selected_text)(
                        &(JsString::from(prefix) + &truncated_value + &spacing + &truncated_desc),
                    );
                }

                let desc_text = (self.theme.description)(&(JsString::from(&spacing) + &truncated_desc));
                return JsString::from(prefix) + &truncated_value + &desc_text;
            }
        }

        let max_width = width as i64 - prefix_width as i64 - 2;
        let truncated_value = self.truncate_primary(item, is_selected, max_width, max_width);
        if is_selected {
            return (self.theme.selected_text)(&(JsString::from(prefix) + &truncated_value));
        }

        JsString::from(prefix) + &truncated_value
    }

    /// The truncated primary value, the spacing after it and the width left for a description.
    fn primary_column(
        &self,
        item: &SelectItem,
        is_selected: bool,
        width: usize,
        primary_column_width: usize,
    ) -> (JsString, String, usize) {
        let prefix_width = visible_width(if is_selected { "→ " } else { "  " });
        let effective_primary_column_width = primary_column_width.min(width.saturating_sub(prefix_width + 4)).max(1);
        let max_primary_width = effective_primary_column_width.saturating_sub(PRIMARY_COLUMN_GAP).max(1);
        let truncated_value = self.truncate_primary(
            item,
            is_selected,
            max_primary_width as i64,
            effective_primary_column_width as i64,
        );
        let truncated_value_width = visible_width(&truncated_value);
        let spacing = " ".repeat(
            effective_primary_column_width
                .saturating_sub(truncated_value_width)
                .max(1),
        );
        let description_start = prefix_width + truncated_value_width + spacing.len();
        let remaining_width = width.saturating_sub(description_start + 2);
        (truncated_value, spacing, remaining_width)
    }

    fn render_visible_item(&self, index: usize, width: usize, primary_column_width: usize) -> JsString {
        let item = &self.items[self.filtered_indices[index]];
        let description_single_line = item
            .description
            .as_ref()
            .map(normalize_to_single_line)
            .map(|description| description.trim());
        let line = self.render_item(
            item,
            index == self.selected_index,
            width,
            description_single_line.as_ref(),
            primary_column_width,
        );
        truncate_to_width_with(line, width, "", false)
    }

    fn notify_selection_change(&self) {
        if let (Some(item), Some(callback)) = (self.get_selected_item(), &self.on_selection_change) {
            callback(item);
        }
    }
}

impl Component for SelectList {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = Vec::new();

        if self.filtered_indices.is_empty() {
            let message = truncate_to_width_with("  No matching commands", width, "", false);
            lines.push((self.theme.no_match)(&message));
            return lines;
        }

        let primary_column_width = self.get_primary_column_width();
        let start_index = self
            .selected_index
            .saturating_sub(self.max_visible / 2)
            .min(self.filtered_indices.len().saturating_sub(self.max_visible));
        let end_index = (start_index + self.max_visible).min(self.filtered_indices.len());

        lines
            .extend((start_index..end_index).map(|index| self.render_visible_item(index, width, primary_column_width)));

        if start_index > 0 || end_index < self.filtered_indices.len() {
            let scroll_text = format!("  ({}/{})", self.selected_index + 1, self.filtered_indices.len());
            lines.push((self.theme.scroll_info)(&truncate_to_width_with(
                &scroll_text,
                width.saturating_sub(2),
                "",
                false,
            )));
        }

        lines
    }

    fn handle_input(&mut self, data: &JsString) {
        let keybindings = get_keybindings();
        if self.move_selection(data, &keybindings) {
            self.notify_selection_change();
        } else if keybindings.matches(data, "tui.select.confirm") {
            if let (Some(item), Some(callback)) = (self.get_selected_item(), &self.on_select) {
                callback(item);
            }
        } else if keybindings.matches(data, "tui.select.cancel")
            && let Some(callback) = &self.on_cancel
        {
            callback();
        }
    }
}

impl SelectList {
    fn move_selection(&mut self, data: &JsString, keybindings: &crate::keybindings::KeybindingsManager) -> bool {
        if keybindings.matches(data, "tui.select.up") {
            self.move_selection_by_one(false);
        } else if keybindings.matches(data, "tui.select.down") {
            self.move_selection_by_one(true);
        } else if keybindings.matches(data, "tui.select.pageUp") {
            self.selected_index = self.selected_index.saturating_sub(self.max_visible);
        } else if keybindings.matches(data, "tui.select.pageDown") {
            self.selected_index = self
                .selected_index
                .saturating_add(self.max_visible)
                .min(self.filtered_indices.len().saturating_sub(1));
        } else {
            return false;
        }
        true
    }

    fn move_selection_by_one(&mut self, down: bool) {
        let count = self.filtered_indices.len();
        if count == 0 {
            return;
        }
        self.selected_index = if down {
            if self.selected_index == count - 1 {
                0
            } else {
                self.selected_index + 1
            }
        } else if self.selected_index == 0 {
            count - 1
        } else {
            self.selected_index - 1
        };
    }
}

fn normalize_to_single_line(text: &JsString) -> JsString {
    let mut normalized = Vec::with_capacity(text.units().len());
    let mut in_line_break = false;
    for unit in text.units() {
        if matches!(*unit, LINE_FEED | CARRIAGE_RETURN) {
            if !in_line_break {
                normalized.push(SPACE);
            }
            in_line_break = true;
        } else {
            normalized.push(*unit);
            in_line_break = false;
        }
    }
    JsString::from_utf16(normalized)
}
