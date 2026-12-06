use super::*;

impl TuiBase {
    pub(super) fn handle_terminal_input(&self, data: &JsString) {
        if data == TERMINAL_FOCUS_IN || data == TERMINAL_FOCUS_OUT {
            return;
        }
        if self.consume_osc11_background_response(data) {
            return;
        }
        if self.consume_terminal_color_scheme_report(data) {
            return;
        }

        let mut current = data.clone();
        let mut previous_id = None;
        while let Some((id, listener)) = next_listener(&self.inner.input_listeners, previous_id) {
            previous_id = Some(id);
            let result = listener(&current);
            if result.consume {
                return;
            }
            if let Some(rewritten) = result.data {
                current = rewritten;
            }
        }
        if previous_id.is_some() && current.is_empty() {
            return;
        }
        let data = &current;

        if self.consume_cell_size_response(data) {
            return;
        }

        let on_debug = self.inner.on_debug.borrow().clone();
        if let Some(on_debug) = on_debug
            && matches_key(data, "shift+ctrl+d")
            && !is_key_release(data)
            && !is_key_repeat(data)
        {
            on_debug();
            return;
        }

        self.restore_overlay_focus_for_input();

        let focused = self.inner.focused_component.borrow().clone();
        if let Some(focused) = focused {
            let wants_input = focused.borrow().wants_input();
            if wants_input {
                let wants_release = focused.borrow().wants_key_release();
                if is_key_release(data) && !wants_release {
                    return;
                }
                focused.borrow_mut().handle_input(data);
                self.apply_deferred_focus_updates();
                self.request_immediate_render();
            }
        }
    }

    pub(super) fn restore_overlay_focus_for_input(&self) {
        let focused_overlay = self
            .inner
            .overlay_stack
            .borrow()
            .iter()
            .find(|entry| {
                self.inner
                    .focused_component
                    .borrow()
                    .as_ref()
                    .is_some_and(|focused| same_component(&entry.borrow().component, focused))
            })
            .cloned();
        if let Some(entry) = focused_overlay
            && !self.is_overlay_visible(&entry)
        {
            if let Some(top) = self.get_topmost_visible_overlay() {
                let component = top.borrow().component.clone();
                self.set_focus(Some(component));
            } else {
                let pre_focus = entry.borrow().pre_focus.clone();
                self.set_focus_internal(pre_focus, OverlayFocusRestorePolicy::Preserve);
            }
        }

        let focus_is_overlay = {
            let focused = self.inner.focused_component.borrow();
            focused.as_ref().is_some_and(|focused| {
                self.inner
                    .overlay_stack
                    .borrow()
                    .iter()
                    .any(|entry| same_component(&entry.borrow().component, focused))
            })
        };
        if !focus_is_overlay {
            match self.get_visible_overlay_focus_restore() {
                OverlayFocusRestoreState::Eligible { overlay } => {
                    let component = overlay.borrow().component.clone();
                    self.set_focus(Some(component));
                }
                OverlayFocusRestoreState::Blocked {
                    overlay,
                    blocked_by,
                    resume,
                } => {
                    let focused = self.get_focused_component();
                    if !focused
                        .as_ref()
                        .is_some_and(|focused| same_component(focused, &blocked_by))
                    {
                        match resume {
                            OverlayBlockedFocusResume::RestoreOverlay => {
                                let component = overlay.borrow().component.clone();
                                self.set_focus(Some(component));
                            }
                            OverlayBlockedFocusResume::FocusTarget(target) => {
                                self.clear_overlay_focus_restore();
                                self.set_focus(target);
                            }
                        }
                    }
                }
                OverlayFocusRestoreState::Inactive => {}
            }
        }
    }

    pub fn set_focus(&self, component: Option<ComponentRef>) {
        self.set_focus_internal(component, OverlayFocusRestorePolicy::Clear);
    }

    pub(super) fn set_focus_internal(
        &self,
        component: Option<ComponentRef>,
        overlay_focus_restore: OverlayFocusRestorePolicy,
    ) {
        let previous_focus = self.inner.focused_component.borrow().clone();
        let mut next_focus = component;
        let previous_focused_overlay = previous_focus.as_ref().and_then(|previous| {
            self.inner
                .overlay_stack
                .borrow()
                .iter()
                .find(|entry| same_component(&entry.borrow().component, previous) && self.is_overlay_visible(entry))
                .cloned()
        });
        let next_focus_is_overlay = next_focus.as_ref().is_some_and(|next| {
            self.inner
                .overlay_stack
                .borrow()
                .iter()
                .any(|entry| same_component(&entry.borrow().component, next))
        });
        let restore_state = self.get_visible_overlay_focus_restore();
        if let Some(next) = next_focus.clone() {
            if !next_focus_is_overlay {
                if let OverlayFocusRestoreState::Blocked {
                    overlay,
                    blocked_by,
                    resume,
                } = &restore_state
                {
                    let blocked_by_is_previous = previous_focus
                        .as_ref()
                        .is_some_and(|previous| same_component(previous, blocked_by));
                    if blocked_by_is_previous {
                        let resume_target = matches!(resume, OverlayBlockedFocusResume::FocusTarget(_));
                        if resume_target || !self.is_component_mounted(blocked_by) {
                            next_focus = self.resolve_blocked_overlay_focus_resume(overlay, resume);
                        } else {
                            *self.inner.overlay_focus_restore.borrow_mut() = OverlayFocusRestoreState::Blocked {
                                overlay: Rc::clone(overlay),
                                blocked_by: next,
                                resume: resume.clone(),
                            };
                        }
                    }
                } else if let Some(previous_overlay) = &previous_focused_overlay
                    && !matches!(restore_state, OverlayFocusRestoreState::Inactive)
                {
                    let restore_overlay = match &restore_state {
                        OverlayFocusRestoreState::Eligible { overlay }
                        | OverlayFocusRestoreState::Blocked { overlay, .. } => Rc::clone(overlay),
                        OverlayFocusRestoreState::Inactive => unreachable!(),
                    };
                    if Rc::ptr_eq(&restore_overlay, previous_overlay)
                        && !self.is_overlay_focus_ancestor(previous_overlay, &next)
                    {
                        *self.inner.overlay_focus_restore.borrow_mut() = OverlayFocusRestoreState::Blocked {
                            overlay: Rc::clone(previous_overlay),
                            blocked_by: next,
                            resume: OverlayBlockedFocusResume::RestoreOverlay,
                        };
                    }
                }
            }
        } else if let OverlayFocusRestoreState::Blocked {
            overlay,
            blocked_by,
            resume,
        } = &restore_state
        {
            let blocked_by_is_previous = previous_focus
                .as_ref()
                .is_some_and(|previous| same_component(previous, blocked_by));
            if blocked_by_is_previous {
                next_focus = self.resolve_blocked_overlay_focus_resume(overlay, resume);
            } else if overlay_focus_restore == OverlayFocusRestorePolicy::Clear {
                self.clear_overlay_focus_restore();
            }
        } else if overlay_focus_restore == OverlayFocusRestorePolicy::Clear {
            self.clear_overlay_focus_restore();
        }

        self.set_component_focus_or_defer(previous_focus.as_ref(), false);
        self.set_component_focus_or_defer(next_focus.as_ref(), true);
        *self.inner.focused_component.borrow_mut() = next_focus.clone();

        let focused_overlay = next_focus.as_ref().and_then(|next| {
            self.inner
                .overlay_stack
                .borrow()
                .iter()
                .find(|entry| same_component(&entry.borrow().component, next) && self.is_overlay_visible(entry))
                .cloned()
        });
        if let Some(overlay) = focused_overlay {
            *self.inner.overlay_focus_restore.borrow_mut() = OverlayFocusRestoreState::Eligible { overlay };
        }
    }

    pub(super) fn set_component_focus_or_defer(&self, component: Option<&ComponentRef>, focused: bool) {
        if let Some(component) = component
            && !set_component_focused_now(component, focused)
        {
            self.inner
                .deferred_focus_updates
                .borrow_mut()
                .push((Rc::clone(component), focused));
        }
    }

    pub(super) fn apply_deferred_focus_updates(&self) {
        let updates = std::mem::take(&mut *self.inner.deferred_focus_updates.borrow_mut());
        for (component, focused) in updates {
            if !set_component_focused_now(&component, focused) {
                self.inner
                    .deferred_focus_updates
                    .borrow_mut()
                    .push((component, focused));
            }
        }
    }

    pub(super) fn clear_overlay_focus_restore(&self) {
        *self.inner.overlay_focus_restore.borrow_mut() = OverlayFocusRestoreState::Inactive;
    }

    pub(super) fn clear_overlay_focus_restore_for(&self, overlay: &OverlayEntryRef) {
        let matches = match &*self.inner.overlay_focus_restore.borrow() {
            OverlayFocusRestoreState::Inactive => false,
            OverlayFocusRestoreState::Eligible { overlay: current }
            | OverlayFocusRestoreState::Blocked { overlay: current, .. } => Rc::ptr_eq(current, overlay),
        };
        if matches {
            self.clear_overlay_focus_restore();
        }
    }

    pub(super) fn resolve_blocked_overlay_focus_resume(
        &self,
        overlay: &OverlayEntryRef,
        resume: &OverlayBlockedFocusResume,
    ) -> Option<ComponentRef> {
        match resume {
            OverlayBlockedFocusResume::RestoreOverlay => Some(overlay.borrow().component.clone()),
            OverlayBlockedFocusResume::FocusTarget(target) => {
                self.clear_overlay_focus_restore();
                target.clone()
            }
        }
    }

    pub(super) fn get_visible_overlay_focus_restore(&self) -> OverlayFocusRestoreState {
        let restore_state = self.inner.overlay_focus_restore.borrow().clone();
        match &restore_state {
            OverlayFocusRestoreState::Inactive => restore_state,
            OverlayFocusRestoreState::Eligible { overlay } | OverlayFocusRestoreState::Blocked { overlay, .. } => {
                let stack = self.inner.overlay_stack.borrow();
                let present = stack.iter().any(|entry| Rc::ptr_eq(entry, overlay));
                let visible = present && self.is_overlay_visible(overlay);
                drop(stack);
                if visible {
                    restore_state
                } else {
                    OverlayFocusRestoreState::Inactive
                }
            }
        }
    }

    pub(super) fn is_overlay_focus_ancestor(&self, entry: &OverlayEntryRef, component: &ComponentRef) -> bool {
        let mut visited: Vec<ComponentRef> = Vec::new();
        let mut current = entry.borrow().pre_focus.clone();
        while let Some(candidate) = current {
            if visited
                .iter()
                .any(|visited_component| same_component(visited_component, &candidate))
            {
                break;
            }
            if same_component(&candidate, component) {
                return true;
            }
            visited.push(candidate.clone());
            current = self
                .inner
                .overlay_stack
                .borrow()
                .iter()
                .find(|overlay| same_component(&overlay.borrow().component, &candidate))
                .and_then(|overlay| overlay.borrow().pre_focus.clone());
        }
        false
    }

    pub(super) fn retarget_overlay_pre_focus(&self, removed: &OverlayEntryRef) {
        let removed_component = removed.borrow().component.clone();
        let removed_pre_focus = removed.borrow().pre_focus.clone();
        for overlay in self.inner.overlay_stack.borrow().iter() {
            if Rc::ptr_eq(overlay, removed) {
                continue;
            }
            let mut entry = overlay.borrow_mut();
            let matches = entry
                .pre_focus
                .as_ref()
                .is_some_and(|pre| same_component(pre, &removed_component));
            if matches {
                entry.pre_focus = removed_pre_focus.clone();
            }
        }
    }
}
