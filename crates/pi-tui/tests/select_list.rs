use pi_js_compat::js_json::JsString;
use std::cell::RefCell;
use std::rc::Rc;

use pi_tui::components::select_list::{
    SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme, SelectListTruncatePrimaryContext,
};
use pi_tui::tui::Component;
use pi_tui::utils::{strip_terminal_sequences, visible_width};

fn list(items: Vec<SelectItem>, max_visible: usize) -> SelectList {
    SelectList::new(
        items,
        max_visible,
        SelectListTheme::plain(),
        SelectListLayoutOptions::default(),
    )
}

fn item(value: &str) -> SelectItem {
    SelectItem::new(value, value)
}

fn visible_index(line: &JsString, text: &str) -> usize {
    let index = line.find(text).expect("line must contain text");
    visible_width(line.slice(0, index))
}

#[tokio::test]
async fn slash_hint_description_fits_at_width_53() {
    use pi_tui::autocomplete::{CombinedAutocompleteProvider, CommandEntry, SlashCommand};

    let command = SlashCommand {
        argument_hint: Some("<PR-URL>\n".into()),
        description: Some("Review".into()),
        ..SlashCommand::new("pr")
    };
    let provider = CombinedAutocompleteProvider::new(vec![CommandEntry::Command(command)], ".", None);
    let suggestions = provider
        .get_suggestions(&["/pr".into()], 0, 3, Default::default())
        .await
        .unwrap();
    let items = suggestions
        .items
        .into_iter()
        .map(|item| SelectItem {
            value: item.value,
            label: item.label,
            description: item.description,
        })
        .collect();
    assert!(list(items, 1).render(53)[0].ends_with("<PR-URL> — Review"));
}

#[test]
fn normalizes_multiline_descriptions_to_single_line() {
    let items = vec![SelectItem::new("test", "test").with_description("Line one\nLine two\nLine three")];
    let mut list = list(items, 5);
    let rendered = list.render(100);

    assert!(!rendered.is_empty());
    assert!(!rendered[0].contains('\n'));
    assert!(rendered[0].contains("Line one Line two Line three"));
}

#[test]
fn keeps_descriptions_aligned_when_primary_text_is_truncated() {
    let items = vec![
        SelectItem::new("short", "short").with_description("short description"),
        SelectItem::new(
            "very-long-command-name-that-needs-truncation",
            "very-long-command-name-that-needs-truncation",
        )
        .with_description("long description"),
    ];
    let mut list = list(items, 5);
    let rendered = list.render(80);

    assert_eq!(visible_index(&rendered[0], "short description"), 34);
    assert_eq!(visible_index(&rendered[1], "long description"), 34);
}

#[test]
fn uses_configured_minimum_primary_column_width() {
    let items = vec![
        item("a").with_description("first"),
        item("bb").with_description("second"),
    ];
    let layout = SelectListLayoutOptions {
        min_primary_column_width: Some(12),
        max_primary_column_width: Some(20),
        ..SelectListLayoutOptions::default()
    };
    let mut list = SelectList::new(items, 5, SelectListTheme::plain(), layout);
    let rendered = list.render(80);

    assert_eq!(visible_index(&rendered[0], "first"), 14);
    assert_eq!(visible_index(&rendered[1], "second"), 14);
}

#[test]
fn uses_configured_maximum_primary_column_width() {
    let items = vec![
        item("very-long-command-name-that-needs-truncation").with_description("first"),
        item("short").with_description("second"),
    ];
    let layout = SelectListLayoutOptions {
        min_primary_column_width: Some(12),
        max_primary_column_width: Some(20),
        ..SelectListLayoutOptions::default()
    };
    let mut list = SelectList::new(items, 5, SelectListTheme::plain(), layout);
    let rendered = list.render(80);

    assert_eq!(visible_index(&rendered[0], "first"), 22);
    assert_eq!(visible_index(&rendered[1], "second"), 22);

    list.set_filter("short");
    assert_eq!(visible_index(&list.render(80)[0], "second"), 14);
}

#[test]
fn allows_overriding_primary_truncation_while_preserving_alignment() {
    let items = vec![
        item("very-long-command-name-that-needs-truncation").with_description("first"),
        item("short").with_description("second"),
    ];
    let layout = SelectListLayoutOptions {
        min_primary_column_width: Some(12),
        max_primary_column_width: Some(12),
        truncate_primary: Some(Rc::new(|context: &SelectListTruncatePrimaryContext<'_>| {
            if (context.text.len() as i64) <= context.max_width {
                return context.text.clone();
            }
            let keep = context.max_width.saturating_sub(1).max(0) as usize;
            context.text.slice(0, keep.min(context.text.len())) + "…"
        })),
    };
    let mut list = SelectList::new(items, 5, SelectListTheme::plain(), layout);
    let rendered = list.render(80);

    assert!(rendered[0].contains('…'));
    assert_eq!(
        visible_index(&rendered[0], "first"),
        visible_index(&rendered[1], "second")
    );
}

#[test]
fn up_and_down_wrap_and_notify_selection_change() {
    let mut list = list(vec![item("one"), item("two"), item("three")], 5);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&changes);
    list.on_selection_change = Some(Rc::new(move |item: &SelectItem| {
        sink.borrow_mut().push(item.value.clone());
    }));

    list.handle_input(&pi_js_compat::js_json::JsString::from("\x1b[A"));
    assert_eq!(list.selected_index(), 2);
    list.handle_input(&pi_js_compat::js_json::JsString::from("\x1b[B"));
    assert_eq!(list.selected_index(), 0);
    list.handle_input(&pi_js_compat::js_json::JsString::from("\x1b[B"));
    assert_eq!(list.selected_index(), 1);

    assert_eq!(*changes.borrow(), vec!["three", "one", "two"]);
}

#[test]
fn confirm_and_cancel_invoke_callbacks() {
    let mut list = list(vec![item("one"), item("two")], 5);
    let events = Rc::new(RefCell::new(Vec::new()));
    let select_events = Rc::clone(&events);
    list.on_select = Some(Rc::new(move |item: &SelectItem| {
        select_events.borrow_mut().push(JsString::from("select:") + &item.value);
    }));
    let cancel_events = Rc::clone(&events);
    list.on_cancel = Some(Rc::new(move || {
        cancel_events.borrow_mut().push(JsString::from("cancel"));
    }));

    list.handle_input(&pi_js_compat::js_json::JsString::from("\r"));
    list.handle_input(&pi_js_compat::js_json::JsString::from("\x1b"));
    list.handle_input(&pi_js_compat::js_json::JsString::from("\x03"));

    assert_eq!(*events.borrow(), vec!["select:one", "cancel", "cancel"]);
}

#[test]
fn filtering_resets_selection_and_reports_no_match() {
    let first = SelectItem::new("alpha", "First alpha");
    let second = SelectItem::new("alpha", "Second alpha").with_description("Duplicate value");
    let mut list = list(vec![item("beta"), first.clone(), item("alphabet"), second.clone()], 5);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&changes);
    list.on_selection_change = Some(Rc::new(move |item| sink.borrow_mut().push(item.clone())));
    let confirmed = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&confirmed);
    list.on_select = Some(Rc::new(move |item| sink.borrow_mut().push(item.clone())));

    list.set_selected_index(3);
    list.set_filter("ALPHA");
    assert_eq!(list.selected_index(), 0);
    assert_eq!(list.get_selected_item(), Some(&first));
    assert_eq!(list.render(40), vec!["→ First alpha", "  alphabet", "  Second alpha"]);

    list.set_selected_index(99);
    assert_eq!(list.selected_index(), 2);
    assert_eq!(list.get_selected_item(), Some(&second));
    list.handle_input(&JsString::from("\r"));
    list.handle_input(&JsString::from("\x1b[B"));
    assert_eq!(list.get_selected_item(), Some(&first));
    list.handle_input(&JsString::from("\x1b[A"));
    assert_eq!(list.get_selected_item(), Some(&second));

    list.set_filter("zzz");
    list.set_selected_index(-1);
    list.handle_input(&JsString::from("\r"));
    list.handle_input(&JsString::from("\x1b[B"));
    assert!(list.get_selected_item().is_none());
    assert_eq!(list.render(80), vec!["  No matching commands"]);

    list.set_filter("");
    assert_eq!(list.get_selected_item(), Some(&item("beta")));
    assert_eq!(*changes.borrow(), vec![first, second.clone()]);
    assert_eq!(*confirmed.borrow(), vec![second]);
}

#[test]
fn scrolls_window_and_renders_scroll_indicator() {
    let items: Vec<SelectItem> = (0..10).map(|index| item(&format!("item{index}"))).collect();
    let mut list = list(items, 3);
    list.set_selected_index(9);
    let rendered = list.render(40);

    assert_eq!(rendered.len(), 4);
    assert_eq!(rendered[0], "  item7");
    assert_eq!(rendered[1], "  item8");
    assert_eq!(rendered[2], "→ item9");
    assert_eq!(rendered[3], "  (10/10)");
}

#[test]
fn renders_narrow_no_match_lines_within_the_requested_width() {
    let mut list = list(Vec::new(), 5);

    let rendered = list.render(8);
    assert_eq!(strip_terminal_sequences(&rendered[0]), "  No mat");
    assert_eq!(visible_width(&rendered[0]), 8);
}

#[test]
fn normalizes_multiline_labels_and_pages_selection() {
    let first = SelectItem::new("first", "First\r\nsecond");
    let mut labels = list(vec![first.clone(), item("next")], 1);
    assert_eq!(labels.render(80)[0], "→ First second");
    assert_eq!(labels.get_selected_item(), Some(&first));

    let items = (1..=12).map(|index| item(&format!("item-{index}"))).collect();
    let mut list = list(items, 5);
    list.handle_input(&JsString::from("\x1b[6~"));
    assert_eq!(
        list.get_selected_item().map(|item| item.value.clone()),
        Some("item-6".into())
    );
    list.handle_input(&JsString::from("\x1b[6~"));
    list.handle_input(&JsString::from("\x1b[6~"));
    assert_eq!(
        list.get_selected_item().map(|item| item.value.clone()),
        Some("item-12".into())
    );
    list.handle_input(&JsString::from("\x1b[5~"));
    assert_eq!(
        list.get_selected_item().map(|item| item.value.clone()),
        Some("item-7".into())
    );
}

#[test]
fn uses_label_fallback_value_and_selected_theme() {
    let items = vec![SelectItem::new("value-only", "")];
    let mut list = SelectList::new(
        items,
        5,
        SelectListTheme {
            selected_prefix: Rc::new(|text: &JsString| JsString::from("«") + text + "»"),
            selected_text: Rc::new(|text: &JsString| JsString::from("{") + text + "}"),
            ..SelectListTheme::plain()
        },
        SelectListLayoutOptions::default(),
    );
    let rendered = list.render(20);

    assert_eq!(rendered[0], "{→ value-only}");
}
