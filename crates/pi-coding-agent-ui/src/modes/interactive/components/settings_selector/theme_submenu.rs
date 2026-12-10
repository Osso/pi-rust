//! The theme submenu: single and automatic light/dark theme selection with preview.

use super::*;

fn theme_items(available_themes: &[JsString]) -> Vec<SelectItem> {
    available_themes
        .iter()
        .map(|name| SelectItem::new(name.clone(), name.clone()))
        .collect()
}

const AUTOMATIC_THEME_VALUE: &str = "/";

fn single_mode_theme_items(available_themes: &[JsString]) -> Vec<SelectItem> {
    let mut items = vec![
        SelectItem::new(AUTOMATIC_THEME_VALUE, "Automatic")
            .with_description("Use separate themes for light and dark terminal appearance"),
    ];
    items.extend(theme_items(available_themes));
    items
}

fn preferred_theme(
    available_themes: &[JsString],
    preferred: Option<&JsString>,
    fallback: impl Into<JsString>,
) -> JsString {
    let fallback = fallback.into();
    if let Some(preferred) = preferred
        && available_themes.iter().any(|name| name == preferred)
    {
        return preferred.into();
    }
    if available_themes.iter().any(|name| name == &fallback) {
        return fallback;
    }
    available_themes.first().cloned().unwrap_or(fallback)
}

fn default_automatic_themes(
    current_theme_setting: &JsString,
    available_themes: &[JsString],
) -> crate::modes::interactive::theme::AutoThemeSetting {
    if let Some(auto_theme) = parse_auto_theme_setting(Some(current_theme_setting)) {
        return auto_theme;
    }
    let current_fixed_theme = if current_theme_setting.contains('/') {
        None
    } else {
        Some(current_theme_setting)
    };
    let theme_name = preferred_theme(available_themes, current_fixed_theme, "dark");
    crate::modes::interactive::theme::AutoThemeSetting {
        light_theme: theme_name.clone(),
        dark_theme: theme_name,
    }
}

/// Theme submenu with single/automatic modes.
pub struct ThemeSubmenu {
    pub(super) container: Container,
    input: ComponentRef,
    state: Rc<RefCell<ThemeState>>,
    next_menu: Rc<Cell<Option<ThemeMode>>>,
    callbacks: Rc<SettingsCallbacks>,
    available_themes: Vec<JsString>,
    terminal_theme: TerminalTheme,
    on_done: ThemeDoneFn,
    original_theme_setting: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThemeMode {
    Single,
    Automatic,
}

struct ThemeState {
    mode: ThemeMode,
    single_theme: JsString,
    light_theme: JsString,
    dark_theme: JsString,
}

fn theme_setting(state: &ThemeState) -> JsString {
    match state.mode {
        ThemeMode::Automatic => automatic_setting(state),
        ThemeMode::Single => state.single_theme.clone(),
    }
}
fn automatic_setting(state: &ThemeState) -> JsString {
    js_format!("{}/{}", state.light_theme, state.dark_theme)
}
fn active_automatic_theme(state: &ThemeState, terminal_theme: TerminalTheme) -> JsString {
    if terminal_theme == TerminalTheme::Light {
        state.light_theme.clone()
    } else {
        state.dark_theme.clone()
    }
}

fn automatic_theme_submenu(
    light: bool,
    state: &Rc<RefCell<ThemeState>>,
    callbacks: &Rc<SettingsCallbacks>,
    themes: &[JsString],
    current: &JsString,
    done: SubmenuDone,
) -> ComponentRef {
    let (title, description) = if light {
        ("Light Theme", "Select the theme to use for light terminal appearance")
    } else {
        ("Dark Theme", "Select the theme to use for dark terminal appearance")
    };
    let preview = callbacks.on_theme_preview.clone();
    let cancel_state = state.clone();
    let cancel_preview = preview.clone();
    component(SelectSubmenu::new(
        title,
        description,
        theme_items(themes),
        current,
        store_automatic_theme_callback(light, state.clone(), preview.clone(), done.clone()),
        Rc::new(move || {
            preview_current_theme(&cancel_state, &cancel_preview);
            done(None);
        }),
        preview,
    ))
}

/// Stores the chosen light or dark theme, previews the resulting setting, and closes the submenu.
fn store_automatic_theme_callback(
    light: bool,
    state: Rc<RefCell<ThemeState>>,
    preview: Option<ThemePreviewFn>,
    selected: SubmenuDone,
) -> Rc<dyn Fn(&JsString)> {
    Rc::new(move |value| {
        let mut theme_state = state.borrow_mut();
        let theme = if light {
            &mut theme_state.light_theme
        } else {
            &mut theme_state.dark_theme
        };
        *theme = value.clone();
        drop(theme_state);
        preview_current_theme(&state, &preview);
        selected(Some(value.clone()));
    })
}

/// Single or automatic mode, the fixed theme and the light/dark pair derived from a saved theme setting.
fn initial_theme_state(
    current_theme_setting: &JsString,
    terminal_theme: TerminalTheme,
    available_themes: &[JsString],
) -> ThemeState {
    let auto_theme = parse_auto_theme_setting(Some(current_theme_setting));
    let automatic = default_automatic_themes(current_theme_setting, available_themes);
    let fixed = if auto_theme.is_some() || current_theme_setting.contains('/') {
        None
    } else {
        Some(current_theme_setting)
    };
    let mode = if auto_theme.is_some() {
        ThemeMode::Automatic
    } else {
        ThemeMode::Single
    };
    let active = if terminal_theme == TerminalTheme::Light {
        &automatic.light_theme
    } else {
        &automatic.dark_theme
    };
    let single_theme = preferred_theme(available_themes, fixed.or(auto_theme.as_ref().map(|_| active)), "dark");
    ThemeState {
        mode,
        single_theme,
        light_theme: automatic.light_theme,
        dark_theme: automatic.dark_theme,
    }
}

fn preview_current_theme(state: &RefCell<ThemeState>, preview: &Option<ThemePreviewFn>) {
    let setting = theme_setting(&state.borrow());
    if let Some(preview) = preview {
        preview(&setting);
    }
}

impl ThemeSubmenu {
    pub fn new(
        current_theme_setting: &JsString,
        terminal_theme: TerminalTheme,
        available_themes: Vec<JsString>,
        callbacks: Rc<SettingsCallbacks>,
        on_done: ThemeDoneFn,
    ) -> Self {
        let state = initial_theme_state(current_theme_setting, terminal_theme, &available_themes);
        let mode = state.mode;
        let mut submenu = Self {
            container: Container::new(),
            input: component(Container::new()),
            state: Rc::new(RefCell::new(state)),
            next_menu: Rc::new(Cell::new(None)),
            callbacks,
            available_themes,
            terminal_theme,
            on_done,
            original_theme_setting: current_theme_setting.clone(),
        };
        submenu.show_menu(mode);
        submenu
    }

    fn cancel_callback(&self) -> Rc<dyn Fn()> {
        let callbacks = self.callbacks.clone();
        let original = self.original_theme_setting.clone();
        let done = self.on_done.clone();
        Rc::new(move || {
            if let Some(preview) = &callbacks.on_theme_preview {
                preview(&original);
            }
            done(None);
        })
    }

    fn set_content(&mut self, content: ComponentRef, input: ComponentRef) {
        self.container.clear();
        self.container.add_child(content);
        self.input = input;
    }

    fn show_menu(&mut self, mode: ThemeMode) {
        match mode {
            ThemeMode::Single => self.show_single_menu(),
            ThemeMode::Automatic => self.show_automatic_menu(),
        }
    }

    fn show_single_menu(&mut self) {
        self.state.borrow_mut().mode = ThemeMode::Single;
        let menu = component(SelectSubmenu::new(
            "Theme",
            "Select a theme, or choose Automatic to follow terminal appearance.",
            single_mode_theme_items(&self.available_themes),
            &self.state.borrow().single_theme,
            self.single_theme_select_callback(),
            self.cancel_callback(),
            Some(self.single_theme_preview_callback()),
        ));
        self.set_content(menu.clone(), menu);
    }

    /// Saves the chosen theme, or switches to automatic mode when Automatic is chosen.
    fn single_theme_select_callback(&self) -> Rc<dyn Fn(&JsString)> {
        let state = self.state.clone();
        let next = self.next_menu.clone();
        let callbacks = self.callbacks.clone();
        let done = self.on_done.clone();
        Rc::new(move |value| {
            if value == AUTOMATIC_THEME_VALUE {
                state.borrow_mut().mode = ThemeMode::Automatic;
                let setting = theme_setting(&state.borrow());
                if let Some(preview) = &callbacks.on_theme_preview {
                    preview(&setting);
                }
                next.set(Some(ThemeMode::Automatic));
            } else {
                state.borrow_mut().single_theme = value.clone();
                done(Some(value));
            }
        })
    }

    fn single_theme_preview_callback(&self) -> SelectionChangeFn {
        let preview_state = self.state.clone();
        let preview_callbacks = self.callbacks.clone();
        Rc::new(move |value| {
            let setting = if value == AUTOMATIC_THEME_VALUE {
                automatic_setting(&preview_state.borrow())
            } else {
                value.clone()
            };
            if let Some(preview) = &preview_callbacks.on_theme_preview {
                preview(&setting);
            }
        })
    }

    fn theme_item(&self, light: bool) -> SettingItem {
        let state = self.state.clone();
        let callbacks = self.callbacks.clone();
        let themes = self.available_themes.clone();
        let (id, label, description, current_value) = if light {
            (
                "light-theme",
                "Light theme",
                "Theme to use in automatic mode when the terminal is light",
                self.state.borrow().light_theme.clone(),
            )
        } else {
            (
                "dark-theme",
                "Dark theme",
                "Theme to use in automatic mode when the terminal is dark",
                self.state.borrow().dark_theme.clone(),
            )
        };
        SettingItem {
            id: id.into(),
            label: label.into(),
            description: Some(description.into()),
            current_value,
            values: None,
            submenu: Some(Rc::new(move |current, done| {
                automatic_theme_submenu(light, &state, &callbacks, &themes, current, done)
            })),
        }
    }

    fn automatic_menu_header() -> Container {
        let theme = crate::modes::interactive::theme::current_theme();
        Container::with_children(vec![
            component(Text::new(
                theme.bold(theme.fg(ThemeColor::Accent, "Automatic Theme")),
                0,
                0,
            )),
            component(Spacer::new(1)),
            component(Text::new(
                theme.fg(
                    ThemeColor::Muted,
                    "Choose themes for terminal light and dark appearance.",
                ),
                0,
                0,
            )),
            component(Text::new(
                theme.fg(ThemeColor::Muted, "Light/dark detection requires terminal support."),
                0,
                0,
            )),
            component(Spacer::new(1)),
        ])
    }

    fn automatic_menu_items(&self) -> Vec<SettingItem> {
        vec![
            self.theme_item(true),
            self.theme_item(false),
            SettingItem {
                id: "apply".into(),
                label: "Apply".into(),
                description: Some("Save and go back".into()),
                current_value: "save and go back".into(),
                values: Some(vec!["save and go back".into()]),
                submenu: None,
            },
            SettingItem {
                id: "single-mode".into(),
                label: "Change mode".into(),
                description: Some("Switch to one theme for light and dark".into()),
                current_value: "switch to single theme".into(),
                values: Some(vec!["switch to single theme".into()]),
                submenu: None,
            },
        ]
    }

    fn show_automatic_menu(&mut self) {
        self.state.borrow_mut().mode = ThemeMode::Automatic;
        let mut content = Self::automatic_menu_header();
        let input = component(SettingsList::new(
            self.automatic_menu_items(),
            4,
            get_settings_list_theme(),
            self.automatic_menu_change_callback(),
            self.cancel_callback(),
            SettingsListOptions::default(),
        ));
        content.add_child(input.clone());
        self.set_content(component(content), input);
    }

    /// Handles "Change mode" (back to a single theme) and "Apply" (save the light/dark pair).
    fn automatic_menu_change_callback(&self) -> pi_tui::components::settings_list::SettingsChangeFn {
        let state = self.state.clone();
        let next = self.next_menu.clone();
        let callbacks = self.callbacks.clone();
        let terminal = self.terminal_theme;
        let done = self.on_done.clone();
        Rc::new(move |id, _| {
            if id == "single-mode" {
                let setting = {
                    let mut state = state.borrow_mut();
                    state.mode = ThemeMode::Single;
                    state.single_theme = active_automatic_theme(&state, terminal);
                    state.single_theme.clone()
                };
                if let Some(preview) = &callbacks.on_theme_preview {
                    preview(&setting);
                }
                next.set(Some(ThemeMode::Single));
            } else if id == "apply" {
                let setting = automatic_setting(&state.borrow());
                done(Some(&setting));
            }
        })
    }
}

impl Component for ThemeSubmenu {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }
    fn handle_input(&mut self, data: &JsString) {
        self.input.borrow_mut().handle_input(data);
        if let Some(mode) = self.next_menu.take() {
            self.show_menu(mode);
        }
    }
    fn invalidate(&mut self) {
        self.container.invalidate();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
}
