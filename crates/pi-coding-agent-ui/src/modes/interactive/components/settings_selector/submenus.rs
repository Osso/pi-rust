//! Generic select and warning-settings submenus.

use super::*;

/// Simple select submenu used by the settings and theme dialogs.
pub struct SelectSubmenu {
    pub(super) container: Container,
    select_list: Rc<RefCell<SelectList>>,
}

impl SelectSubmenu {
    pub fn new(
        title: impl Into<JsString>,
        description: impl Into<JsString>,
        options: Vec<SelectItem>,
        current_value: &JsString,
        on_select: Rc<dyn Fn(&JsString)>,
        on_cancel: Rc<dyn Fn()>,
        on_selection_change: Option<SelectionChangeFn>,
    ) -> Self {
        let title = title.into();
        let description = description.into();
        let theme = crate::modes::interactive::theme::current_theme();
        let current_index = options.iter().position(|item| &item.value == current_value);
        let max_visible = options.len().min(10);
        let mut select_list = SelectList::new(
            options,
            max_visible,
            get_select_list_theme(),
            SETTINGS_SUBMENU_SELECT_LIST_LAYOUT,
        );
        if let Some(index) = current_index {
            select_list.set_selected_index(index as isize);
        }
        select_list.on_select = Some(Rc::new(move |item: &SelectItem| on_select(&item.value)));
        select_list.on_cancel = Some(on_cancel);
        if let Some(on_selection_change) = on_selection_change {
            select_list.on_selection_change = Some(Rc::new(move |item: &SelectItem| {
                on_selection_change(&item.value);
            }));
        }
        let select_list = Rc::new(RefCell::new(select_list));
        let children = select_submenu_children(&theme, title, description, select_list.clone());
        Self {
            container: Container::with_children(children),
            select_list,
        }
    }
}

/// Title, optional description, the list and the key hint of a select submenu.
fn select_submenu_children(
    theme: &crate::modes::interactive::theme::Theme,
    title: JsString,
    description: JsString,
    select_list: Rc<RefCell<SelectList>>,
) -> Vec<ComponentRef> {
    let mut children = vec![component(Text::new(
        theme.bold(theme.fg(ThemeColor::Accent, title)),
        0,
        0,
    ))];
    if !description.is_empty() {
        children.push(component(Spacer::new(1)));
        children.push(component(Text::new(theme.fg(ThemeColor::Muted, description), 0, 0)));
    }
    children.push(component(Spacer::new(1)));
    children.push(select_list);
    children.push(component(Spacer::new(1)));
    children.push(component(Text::new(
        theme.fg(ThemeColor::Dim, "  Enter to select · Esc to go back"),
        0,
        0,
    )));
    children
}

impl Component for SelectSubmenu {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        self.select_list.borrow_mut().handle_input(data);
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
}

/// Warning-settings submenu.
pub struct WarningSettingsSubmenu {
    pub(super) container: Container,
    settings_list: Rc<RefCell<SettingsList>>,
}

impl WarningSettingsSubmenu {
    pub fn new(warnings: &Settings, on_change: Rc<dyn Fn(Settings)>, on_cancel: Rc<dyn Fn()>) -> Self {
        let state = RefCell::new(warnings.clone());
        let items = vec![anthropic_extra_usage_item(warnings)];
        let settings_list = SettingsList::new(
            items,
            items_len(1),
            get_settings_list_theme(),
            Rc::new(move |id: &JsString, new_value: &JsString| {
                if id == "anthropic-extra-usage" {
                    let value = {
                        let mut state = state.borrow_mut();
                        state.insert("anthropicExtraUsage".into(), JsValue::Bool(new_value == "true"));
                        state.clone()
                    };
                    on_change(value);
                }
            }),
            on_cancel,
            SettingsListOptions::default(),
        );
        let settings_list = Rc::new(RefCell::new(settings_list));
        Self {
            container: Container::with_children(vec![settings_list.clone()]),
            settings_list,
        }
    }
}

fn anthropic_extra_usage_item(warnings: &Settings) -> SettingItem {
    SettingItem {
        id: "anthropic-extra-usage".into(),
        label: "Anthropic extra usage".into(),
        description: Some("Warn when Anthropic subscription auth may use paid extra usage".into()),
        current_value: bool_value(
            warnings
                .get("anthropicExtraUsage")
                .filter(|value| !matches!(value, JsValue::Null))
                .is_none_or(pi_js_compat::js_json::is_truthy),
        )
        .into(),
        values: Some(bool_values()),
        submenu: None,
    }
}

fn items_len(len: usize) -> usize {
    len.min(10)
}

impl Component for WarningSettingsSubmenu {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, data: &JsString) {
        self.settings_list.borrow_mut().handle_input(data);
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
}
