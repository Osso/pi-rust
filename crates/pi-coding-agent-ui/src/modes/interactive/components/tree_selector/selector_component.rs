//! Dialog layout, focus, and label editing for the session tree selector.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::Duration;

use pi_js_compat::js_json::JsString;
use pi_js_compat::number::js_math_max;
use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::tui::{Component, Container, Focusable, component};

use super::super::dynamic_border::dynamic_border;
use super::widgets::{LabelInputHandle, hide_label_input};
use super::{FilterMode, LabelEditHandler, LabelInput, SearchLine, TreeHelp, TreeList};
use crate::core::session_manager::SessionTreeNode;
use crate::modes::interactive::theme::with_theme;

/// Component that renders a session tree selector for navigation.
pub struct TreeSelectorComponent {
    tree_list: Rc<RefCell<TreeList>>,
    label_input: LabelInputHandle,
    label_input_container: Rc<RefCell<Container>>,
    tree_container: Rc<RefCell<Container>>,
    on_label_change: Option<LabelEditHandler>,
    focused: Rc<Cell<bool>>,
    container: Container,
}

/// Initial selection and filter for the tree dialog.
pub struct TreeSelectorOptions {
    pub initial_selected_id: Option<JsString>,
    pub initial_filter_mode: Option<FilterMode>,
}

impl TreeSelectorComponent {
    pub fn new(
        tree: Vec<SessionTreeNode>,
        current_leaf_id: Option<JsString>,
        terminal_height: f64,
        on_select: Rc<dyn Fn(JsString, FilterMode)>,
        on_cancel: Rc<dyn Fn()>,
        on_label_change: Option<LabelEditHandler>,
        options: TreeSelectorOptions,
    ) -> Self {
        let TreeSelectorOptions {
            initial_selected_id,
            initial_filter_mode,
        } = options;
        let max_visible_lines = js_math_max(5.0, (terminal_height / 2.0).floor());
        let is_empty = tree.is_empty();
        let mut tree_list = TreeList::new(
            &tree,
            current_leaf_id,
            max_visible_lines,
            initial_selected_id,
            initial_filter_mode,
        );
        tree_list.on_select = Some(on_select);
        tree_list.on_cancel = Some(on_cancel.clone());
        let tree_list = Rc::new(RefCell::new(tree_list));

        let mut component = Self {
            tree_list,
            label_input: Rc::new(RefCell::new(None)),
            label_input_container: Rc::new(RefCell::new(Container::new())),
            tree_container: Rc::new(RefCell::new(Container::new())),
            on_label_change,
            focused: Rc::new(Cell::new(false)),
            container: Container::new(),
        };
        component.wire_label_edit();
        component.rebuild_layout();
        if is_empty {
            tokio::task::spawn_local(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                on_cancel();
            });
        }
        component
    }

    fn wire_label_edit(&self) {
        let tree_list = self.tree_list.clone();
        let label_input = self.label_input.clone();
        let label_input_container = self.label_input_container.clone();
        let tree_container = self.tree_container.clone();
        let on_label_change = self.on_label_change.clone();
        let focused = self.focused.clone();
        self.tree_list.borrow_mut().on_label_edit = Some(Rc::new(move |entry_id, current_label| {
            let mut input = LabelInput::new(entry_id, current_label);
            input.set_focused(focused.get());
            let submit_tree_list = tree_list.clone();
            let submit_label_input = label_input.clone();
            let submit_label_container = label_input_container.clone();
            let submit_tree_container = tree_container.clone();
            let submit_label_change = on_label_change.clone();
            input.on_submit = Some(Rc::new(move |id, label| {
                submit_tree_list.borrow_mut().update_node_label(id, label, None);
                if let Some(callback) = &submit_label_change {
                    callback(id, label);
                }
                hide_label_input(
                    &submit_label_input,
                    &submit_label_container,
                    &submit_tree_container,
                    &submit_tree_list,
                );
            }));
            let cancel_tree_list = tree_list.clone();
            let cancel_label_input = label_input.clone();
            let cancel_label_container = label_input_container.clone();
            let cancel_tree_container = tree_container.clone();
            input.on_cancel = Some(Rc::new(move || {
                hide_label_input(
                    &cancel_label_input,
                    &cancel_label_container,
                    &cancel_tree_container,
                    &cancel_tree_list,
                );
            }));
            let input = Rc::new(RefCell::new(input));
            *label_input.borrow_mut() = Some(input.clone());
            tree_container.borrow_mut().clear();
            label_input_container.borrow_mut().clear();
            label_input_container.borrow_mut().add_child(input);
        }));
    }

    fn rebuild_layout(&mut self) {
        self.container.clear();
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(component(dynamic_border()));
        self.container.add_child(component(Text::new(
            with_theme(|theme| theme.bold("  Session Tree")),
            1,
            0,
        )));
        self.container.add_child(component(TreeHelp));
        self.container
            .add_child(component(SearchLine::new(Rc::clone(&self.tree_list))));
        self.container.add_child(component(dynamic_border()));
        self.container.add_child(component(Spacer::new(1)));

        self.tree_container.borrow_mut().clear();
        self.tree_container.borrow_mut().add_child(self.tree_list.clone());
        self.container.add_child(self.tree_container.clone());
        self.container.add_child(self.label_input_container.clone());
        self.container.add_child(component(Spacer::new(1)));
        self.container.add_child(component(dynamic_border()));
    }

    pub fn tree_list(&self) -> &Rc<RefCell<TreeList>> {
        &self.tree_list
    }
}

impl Drop for TreeSelectorComponent {
    fn drop(&mut self) {
        self.tree_list.borrow_mut().on_label_edit = None;
        self.label_input.borrow_mut().take();
        self.label_input_container.borrow_mut().clear();
        self.tree_container.borrow_mut().clear();
    }
}

impl Deref for TreeSelectorComponent {
    type Target = Container;
    fn deref(&self) -> &Container {
        &self.container
    }
}
impl DerefMut for TreeSelectorComponent {
    fn deref_mut(&mut self) -> &mut Container {
        &mut self.container
    }
}
impl Component for TreeSelectorComponent {
    fn as_container(&self) -> Option<&Container> {
        Some(&self.container)
    }
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, key_data: &JsString) {
        let label_input = self.label_input.borrow().clone();
        if let Some(label_input) = label_input {
            label_input.borrow_mut().handle_input(key_data);
        } else {
            self.tree_list.borrow_mut().handle_input(key_data);
        }
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
}

impl Focusable for TreeSelectorComponent {
    fn focused(&self) -> bool {
        self.focused.get()
    }
    fn set_focused(&mut self, focused: bool) {
        self.focused.set(focused);
        if let Some(input) = self.label_input.borrow().as_ref() {
            input.borrow_mut().set_focused(focused);
        }
    }
}
