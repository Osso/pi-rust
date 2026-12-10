//! Whole common-pin `components/model-selector.ts`: synchronous registry refresh,
//! deferred model publication and inherited Container/Input behavior.

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

use pi_ai::{models::models_are_equal, types::Model};
use pi_js_compat::{js_format, js_json::JsString, locale_compare};
use pi_tui::components::input::InputOptions;
use pi_tui::tui::component;
use pi_tui::{Component, Container, Focusable, Input, Spacer, Text};

use crate::core::{model_registry::ModelRegistry, model_resolver::ScopedModel};
use crate::modes::interactive::{
    components::{dynamic_border::dynamic_border, keybinding_hints::key_hint},
    model_search::{ModelSearchItem, search_models},
    theme::{ThemeColor, with_theme},
};

/// The selector's sole TUI dependency.
pub trait ModelSelectorUi {
    fn request_render(&self);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelScope {
    All,
    Scoped,
}

/// Shared with Input.onSubmit so submitting the actual child never reborrows its parent.
#[derive(Default)]
struct Selection {
    models: Vec<Rc<Model>>,
    index: usize,
}
impl Selection {
    fn selected_model(&self) -> Option<Rc<Model>> {
        self.models.get(self.index).cloned()
    }
}

pub struct ModelSelectorComponent {
    container: Container,
    search_input: Rc<RefCell<Input>>,
    list_container: Rc<RefCell<Container>>,
    all_models: Vec<Rc<Model>>,
    scoped_model_items: Vec<Rc<Model>>,
    selection: Rc<RefCell<Selection>>,
    current_model: Option<Model>,
    model_registry: ModelRegistry,
    on_select: Rc<dyn Fn(&Model)>,
    on_cancel: Rc<dyn Fn()>,
    error_message: Option<JsString>,
    ui: Rc<dyn ModelSelectorUi>,
    scoped_models: Vec<ScopedModel>,
    scope: ModelScope,
    scope_text: Option<Rc<RefCell<Text>>>,
    scope_hint_text: Option<Rc<RefCell<Text>>>,
    focused: bool,
}

/// Search input prefilled with `initial_search_input` that submits the highlighted model.
fn build_search_input(
    initial_search_input: Option<&JsString>,
    selection: Rc<RefCell<Selection>>,
    on_select: Rc<dyn Fn(&Model)>,
) -> Rc<RefCell<Input>> {
    let search_input = Rc::new(RefCell::new(Input::new(InputOptions::default())));
    if let Some(initial) = initial_search_input.filter(|value| !value.is_empty()) {
        search_input.borrow_mut().set_value(initial);
    }
    search_input.borrow_mut().on_submit = Some(Rc::new(move |_| {
        let model = selection.borrow().selected_model();
        if let Some(model) = model {
            on_select(&model);
        }
    }));
    search_input
}

impl ModelSelectorComponent {
    pub fn new(
        ui: Rc<dyn ModelSelectorUi>,
        current_model: Option<Model>,
        model_registry: ModelRegistry,
        scoped_models: Vec<ScopedModel>,
        on_select: Rc<dyn Fn(&Model)>,
        on_cancel: Rc<dyn Fn()>,
        initial_search_input: Option<&JsString>,
    ) -> Rc<RefCell<Self>> {
        let selection = Rc::new(RefCell::new(Selection::default()));
        let search_input = build_search_input(initial_search_input, selection.clone(), on_select.clone());
        let scope = if scoped_models.is_empty() {
            ModelScope::All
        } else {
            ModelScope::Scoped
        };
        let mut selector = Self {
            container: Container::new(),
            search_input,
            list_container: Rc::new(RefCell::new(Container::new())),
            all_models: vec![],
            scoped_model_items: vec![],
            selection,
            current_model,
            model_registry,
            on_select,
            on_cancel,
            error_message: None,
            ui,
            scoped_models,
            scope,
            scope_text: None,
            scope_hint_text: None,
            focused: false,
        };
        selector.mount_children();
        selector.load_models()
    }

    fn load_models(mut self) -> Rc<RefCell<Self>> {
        // Frozen138 refresh is outside the getter catch. Its rejection is
        // unhandled after construction; eager work still precedes the first await.
        let models = self.model_registry.refresh().map(|()| {
            self.error_message = self.model_registry.get_error().filter(|error| !error.is_empty());
            self.model_registry.get_available()
        });
        let selector = Rc::new(RefCell::new(self));
        let pending = selector.clone();
        tokio::task::spawn_local(async move {
            tokio::task::yield_now().await;
            let models = match models {
                Ok(models) => models,
                Err(error) => crate::utils::uncaught::throw_callback_uncaught(error),
            };
            let ui = {
                let mut selector = pending.borrow_mut();
                match models {
                    Ok(models) => {
                        selector.publish_models(models);
                        selector.refresh_search_results();
                    }
                    Err(error) => {
                        selector.error_message = Some(error.message);
                        selector.update_list();
                    }
                }
                selector.ui.clone()
            };
            ui.request_render();
        });
        selector
    }

    fn refresh_search_results(&mut self) {
        // The query may have changed while the models loaded.
        let query = self.search_input.borrow().get_value().clone();
        if query.is_empty() {
            self.update_list();
        } else {
            self.filter_models(&query);
        }
    }

    fn mount_children(&mut self) {
        self.container.add_child(component(dynamic_border()));
        self.container.add_child(component(Spacer::new(1)));
        if self.scoped_models.is_empty() {
            self.container.add_child(component(Text::new(
                with_theme(|theme| {
                    theme.fg(
                        ThemeColor::Warning,
                        "Only showing models from configured providers. Use /login to add providers.",
                    )
                }),
                0,
                0,
            )));
        } else {
            let scope = Rc::new(RefCell::new(Text::new(self.get_scope_text(), 0, 0)));
            let hint = Rc::new(RefCell::new(Text::new(Self::get_scope_hint_text(), 0, 0)));
            self.container.add_child(scope.clone());
            self.container.add_child(hint.clone());
            self.scope_text = Some(scope);
            self.scope_hint_text = Some(hint);
        }
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(self.search_input.clone());
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(self.list_container.clone());
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(component(dynamic_border()));
    }

    fn publish_models(&mut self, models: Vec<Model>) {
        self.all_models = self.sort_models(models.into_iter().map(Rc::new).collect());
        let registry = &self.model_registry;
        self.scoped_model_items = self
            .scoped_models
            .iter()
            .filter_map(|scoped| {
                let provider = scoped.model.provider.as_str();
                let id = scoped.model.id.as_str();
                if registry.is_model_disabled(provider, id) {
                    return None;
                }
                registry.find(provider, id).map(Rc::new)
            })
            .collect();
        let mut selection = self.selection.borrow_mut();
        selection.models = self.active_models().to_vec();
        selection.index = self
            .current_index(&selection.models)
            .unwrap_or_else(|| selection.index.min(selection.models.len().saturating_sub(1)));
    }

    fn active_models(&self) -> &[Rc<Model>] {
        match self.scope {
            ModelScope::All => &self.all_models,
            ModelScope::Scoped => &self.scoped_model_items,
        }
    }

    fn current_index(&self, models: &[Rc<Model>]) -> Option<usize> {
        models
            .iter()
            .position(|model| models_are_equal(self.current_model.as_ref(), Some(model)))
    }

    fn sort_models(&self, mut models: Vec<Rc<Model>>) -> Vec<Rc<Model>> {
        models.sort_by(|a, b| {
            let current = |model: &Model| models_are_equal(self.current_model.as_ref(), Some(model));
            current(b)
                .cmp(&current(a))
                .then_with(|| locale_compare(&a.provider, &b.provider))
        });
        models
    }

    fn get_scope_text(&self) -> JsString {
        with_theme(|theme| {
            let all = theme.fg(
                if self.scope == ModelScope::All {
                    ThemeColor::Accent
                } else {
                    ThemeColor::Muted
                },
                "all",
            );
            let scoped = theme.fg(
                if self.scope == ModelScope::Scoped {
                    ThemeColor::Accent
                } else {
                    ThemeColor::Muted
                },
                "scoped",
            );
            js_format!(
                "{}{}{}{}",
                theme.fg(ThemeColor::Muted, "Scope: "),
                all,
                theme.fg(ThemeColor::Muted, " | "),
                scoped
            )
        })
    }
    fn get_scope_hint_text() -> JsString {
        key_hint("tui.input.tab", "scope") + with_theme(|theme| theme.fg(ThemeColor::Muted, " (all/scoped)"))
    }
    fn set_scope(&mut self, scope: ModelScope) {
        if self.scope == scope {
            return;
        }
        self.scope = scope;
        self.selection.borrow_mut().index = self.current_index(self.active_models()).unwrap_or(0);
        let query = self.search_input.borrow().get_value().clone();
        self.filter_models(&query);
        if let Some(text) = &self.scope_text {
            text.borrow_mut().set_text(self.get_scope_text());
        }
    }
    fn filter_models(&self, query: &JsString) {
        let filtered = if query.is_empty() {
            self.active_models().to_vec()
        } else {
            search_models(self.active_models(), query, |model| ModelSearchItem {
                id: model.id.clone(),
                provider: model.provider.clone(),
                name: Some(model.name.clone()),
            })
        };
        {
            let mut selection = self.selection.borrow_mut();
            selection.models = filtered;
            selection.index = if query.is_empty() {
                selection.index.min(selection.models.len().saturating_sub(1))
            } else {
                0
            };
        }
        self.update_list();
    }

    fn model_line(&self, item: &Model, index: usize, selected: usize) -> JsString {
        with_theme(|theme| {
            let current = models_are_equal(self.current_model.as_ref(), Some(item));
            let badge = theme.fg(ThemeColor::Muted, js_format!("[{}]", item.provider));
            let check = if current {
                theme.fg(ThemeColor::Success, " ✓")
            } else {
                JsString::default()
            };
            let model = if index == selected {
                theme.fg(ThemeColor::Accent, "→ ") + theme.fg(ThemeColor::Accent, item.id.as_str())
            } else {
                js_format!("  {}", item.id)
            };
            js_format!("{} {}{}", model, badge, check)
        })
    }

    fn update_list(&self) {
        let selection = self.selection.borrow();
        let mut list = self.list_container.borrow_mut();
        list.clear();
        let max_visible = 10;
        let start = (selection.index as isize - 5)
            .min(selection.models.len() as isize - max_visible as isize)
            .max(0) as usize;
        let end = (start + max_visible).min(selection.models.len());
        for index in start..end {
            list.add_child(component(Text::new(
                self.model_line(&selection.models[index], index, selection.index),
                0,
                0,
            )));
        }
        if start > 0 || end < selection.models.len() {
            let line = with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    js_format!("  ({}/{})", selection.index + 1, selection.models.len()),
                )
            });
            list.add_child(component(Text::new(line, 0, 0)));
        }
        self.append_list_footer(&mut list, &selection);
    }

    /// Adds the error lines, the empty-list notice, or the highlighted model's name below the list.
    fn append_list_footer(&self, list: &mut Container, selection: &Selection) {
        if let Some(error) = &self.error_message {
            for line in error.split('\n') {
                list.add_child(component(Text::new(
                    with_theme(|theme| theme.fg(ThemeColor::Error, line)),
                    0,
                    0,
                )));
            }
        } else if selection.models.is_empty() {
            list.add_child(component(Text::new(
                with_theme(|theme| theme.fg(ThemeColor::Muted, "  No matching models")),
                0,
                0,
            )));
        } else {
            list.add_child(component(Spacer::new(1)));
            list.add_child(component(Text::new(
                with_theme(|theme| {
                    theme.fg(
                        ThemeColor::Muted,
                        js_format!("  Model Name: {}", selection.models[selection.index].name),
                    )
                }),
                0,
                0,
            )));
        }
    }

    pub fn get_search_input(&self) -> Rc<RefCell<Input>> {
        self.search_input.clone()
    }
    pub fn selected_index(&self) -> usize {
        self.selection.borrow().index
    }
    pub fn scope(&self) -> &'static str {
        if self.scope == ModelScope::All { "all" } else { "scoped" }
    }

    fn toggle_scope(&mut self) {
        if self.scope_text.is_none() {
            return;
        }
        self.set_scope(if self.scope == ModelScope::All {
            ModelScope::Scoped
        } else {
            ModelScope::All
        });
        if let Some(text) = &self.scope_hint_text {
            text.borrow_mut().set_text(Self::get_scope_hint_text());
        }
    }

    fn move_selection(&mut self, up: bool) {
        {
            let mut selection = self.selection.borrow_mut();
            let length = selection.models.len();
            if length == 0 {
                return;
            }
            selection.index = match (up, selection.index) {
                (true, 0) => length - 1,
                (true, index) => index - 1,
                (false, index) if index == length - 1 => 0,
                (false, index) => index + 1,
            };
        }
        self.update_list();
    }

    fn update_search(&mut self, data: &JsString) {
        let previous_query = self.search_input.borrow().get_value().clone();
        self.search_input.borrow_mut().handle_input(data);
        let query = self.search_input.borrow().get_value().clone();
        if query != previous_query {
            self.filter_models(&query);
        }
    }
}

impl Deref for ModelSelectorComponent {
    type Target = Container;
    fn deref(&self) -> &Container {
        &self.container
    }
}
impl DerefMut for ModelSelectorComponent {
    fn deref_mut(&mut self) -> &mut Container {
        &mut self.container
    }
}
impl Focusable for ModelSelectorComponent {
    fn focused(&self) -> bool {
        self.focused
    }
    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.search_input.borrow_mut().set_focused(focused);
    }
}
impl Component for ModelSelectorComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }
    fn handle_input(&mut self, data: &JsString) {
        let kb = pi_tui::get_keybindings();
        if kb.matches(data, "tui.input.tab") {
            self.toggle_scope();
        } else if kb.matches(data, "tui.select.up") {
            self.move_selection(true);
        } else if kb.matches(data, "tui.select.down") {
            self.move_selection(false);
        } else if kb.matches(data, "tui.select.confirm") {
            let model = self.selection.borrow().selected_model();
            if let Some(model) = model {
                (self.on_select)(&model);
            }
        } else if kb.matches(data, "tui.select.cancel") {
            (self.on_cancel)();
        } else {
            self.update_search(data);
        }
    }
    fn invalidate(&mut self) {
        self.container.invalidate();
    }
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}
