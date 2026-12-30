use super::*;

impl TuiBase {
    pub(super) fn is_component_mounted(&self, component: &ComponentRef) -> bool {
        self.inner
            .children
            .borrow()
            .iter()
            .any(|root| contains_component(root, component))
    }

    pub(super) fn is_overlay_visible(&self, entry: &OverlayEntryRef) -> bool {
        let entry = entry.borrow();
        if entry.hidden {
            return false;
        }
        if let Some(options) = &entry.options
            && let Some(visible) = &options.visible
        {
            return visible(
                self.inner.terminal.borrow().columns(),
                self.inner.terminal.borrow().rows(),
            );
        }
        true
    }

    pub(super) fn get_topmost_visible_overlay(&self) -> Option<OverlayEntryRef> {
        let stack = self.inner.overlay_stack.borrow().clone();
        let mut topmost: Option<OverlayEntryRef> = None;
        for overlay in stack {
            let (non_capturing, focus_order) = {
                let entry = overlay.borrow();
                (
                    entry.options.as_ref().is_some_and(|options| options.non_capturing),
                    entry.focus_order,
                )
            };
            if non_capturing || !self.is_overlay_visible(&overlay) {
                continue;
            }
            let replace = match &topmost {
                Some(current) => focus_order > current.borrow().focus_order,
                None => true,
            };
            if replace {
                topmost = Some(overlay);
            }
        }
        topmost
    }

    pub fn show_overlay(&self, component: ComponentRef, options: Option<OverlayOptions>) -> OverlayHandle {
        self.inner
            .focus_order_counter
            .set(self.inner.focus_order_counter.get() + 1);
        let entry = Rc::new(RefCell::new(OverlayEntry {
            component: component.clone(),
            options: options.clone(),
            pre_focus: self.get_focused_component(),
            hidden: false,
            focus_order: self.inner.focus_order_counter.get(),
        }));
        self.inner.overlay_stack.borrow_mut().push(Rc::clone(&entry));
        let non_capturing = options.as_ref().is_some_and(|options| options.non_capturing);
        if !non_capturing && self.is_overlay_visible(&entry) {
            self.set_focus(Some(component));
        }
        self.hide_terminal_cursor();
        self.request_render(false);
        OverlayHandle {
            base: self.clone(),
            entry,
        }
    }

    pub(super) fn hide_terminal_cursor(&self) {
        if !self.inner.stopped.get() {
            self.inner.placed_cursor.set(None);
            self.inner.terminal.borrow_mut().hide_cursor();
        }
    }

    pub fn hide_overlay(&self) {
        let overlay = self
            .inner
            .overlay_stack
            .borrow()
            .iter()
            .max_by_key(|entry| entry.borrow().focus_order)
            .cloned();
        if let Some(overlay) = overlay {
            self.remove_overlay(&overlay);
        }
    }

    pub(super) fn remove_overlay(&self, entry: &OverlayEntryRef) {
        let index = self
            .inner
            .overlay_stack
            .borrow()
            .iter()
            .position(|candidate| Rc::ptr_eq(candidate, entry));
        let Some(index) = index else {
            return;
        };
        self.clear_overlay_focus_restore_for(entry);
        self.retarget_overlay_pre_focus(entry);
        self.inner.overlay_stack.borrow_mut().remove(index);
        let component = entry.borrow().component.clone();
        self.refocus_if_overlay_focused(entry, &component);
        if self.inner.overlay_stack.borrow().is_empty() {
            self.hide_terminal_cursor();
        }
        self.request_render(false);
    }

    /// Moves focus off `component` when it is focused: topmost visible overlay, else the entry's prior focus.
    pub(super) fn refocus_if_overlay_focused(&self, entry: &OverlayEntryRef, component: &ComponentRef) {
        let focused = self.get_focused_component();
        if focused
            .as_ref()
            .is_some_and(|focused| same_component(focused, component))
        {
            let fallback = self
                .get_topmost_visible_overlay()
                .map(|top| top.borrow().component.clone())
                .or_else(|| entry.borrow().pre_focus.clone());
            self.set_focus(fallback);
        }
    }

    pub(super) fn set_overlay_hidden(&self, entry: &OverlayEntryRef, hidden: bool) {
        if entry.borrow().hidden == hidden {
            return;
        }
        entry.borrow_mut().hidden = hidden;
        let component = entry.borrow().component.clone();
        if hidden {
            self.clear_overlay_focus_restore_for(entry);
            self.refocus_if_overlay_focused(entry, &component);
        } else {
            let non_capturing = entry
                .borrow()
                .options
                .as_ref()
                .is_some_and(|options| options.non_capturing);
            if !non_capturing && self.is_overlay_visible(entry) {
                self.inner
                    .focus_order_counter
                    .set(self.inner.focus_order_counter.get() + 1);
                entry.borrow_mut().focus_order = self.inner.focus_order_counter.get();
                self.set_focus(Some(component));
            }
        }
        self.request_render(false);
    }

    pub(super) fn focus_overlay(&self, entry: &OverlayEntryRef) {
        let present = self
            .inner
            .overlay_stack
            .borrow()
            .iter()
            .any(|candidate| Rc::ptr_eq(candidate, entry));
        if !present || !self.is_overlay_visible(entry) {
            return;
        }
        self.inner
            .focus_order_counter
            .set(self.inner.focus_order_counter.get() + 1);
        entry.borrow_mut().focus_order = self.inner.focus_order_counter.get();
        let component = entry.borrow().component.clone();
        self.set_focus(Some(component));
        self.request_render(false);
    }

    pub(super) fn unfocus_overlay(&self, entry: &OverlayEntryRef, target: Option<Option<ComponentRef>>) {
        let component = entry.borrow().component.clone();
        let focused = self.get_focused_component();
        let is_focused = focused
            .as_ref()
            .is_some_and(|focused| same_component(focused, &component));
        let restore_state = self.inner.overlay_focus_restore.borrow().clone();
        let has_pending_restore = match &restore_state {
            OverlayFocusRestoreState::Inactive => false,
            OverlayFocusRestoreState::Eligible { overlay } | OverlayFocusRestoreState::Blocked { overlay, .. } => {
                Rc::ptr_eq(overlay, entry)
            }
        };
        if !is_focused && !has_pending_restore {
            return;
        }
        if let OverlayFocusRestoreState::Blocked {
            overlay, blocked_by, ..
        } = &restore_state
        {
            let blocked_matches = Rc::ptr_eq(overlay, entry)
                && focused
                    .as_ref()
                    .is_some_and(|focused| same_component(focused, blocked_by));
            if blocked_matches {
                if let Some(target) = target {
                    *self.inner.overlay_focus_restore.borrow_mut() = OverlayFocusRestoreState::Blocked {
                        overlay: Rc::clone(entry),
                        blocked_by: Rc::clone(blocked_by),
                        resume: OverlayBlockedFocusResume::FocusTarget(target),
                    };
                } else {
                    self.clear_overlay_focus_restore();
                }
                self.request_render(false);
                return;
            }
        }
        self.clear_overlay_focus_restore_for(entry);
        if is_focused || target.is_some() {
            let top_visible = self.get_topmost_visible_overlay();
            let fallback = top_visible
                .filter(|top| !Rc::ptr_eq(top, entry))
                .map(|top| top.borrow().component.clone())
                .or_else(|| entry.borrow().pre_focus.clone());
            self.set_focus(target.unwrap_or(fallback));
        }
        self.request_render(false);
    }

    pub(super) fn is_overlay_focused(&self, entry: &OverlayEntryRef) -> bool {
        let component = entry.borrow().component.clone();
        self.get_focused_component()
            .as_ref()
            .is_some_and(|focused| same_component(focused, &component))
    }
}
