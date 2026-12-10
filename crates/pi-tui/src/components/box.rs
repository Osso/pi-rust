//! Ported from `packages/tui/src/components/box.ts`.
//!
//! Container that applies horizontal/vertical padding and an optional background
//! to all child lines. The cache is validated by sampling the background
//! callback (`setBgFn` intentionally does not invalidate, matching the source).

use std::rc::Rc;

use super::text::StyleFn;
use pi_js_compat::js_json::JsString;

use crate::tui::{Component, ComponentRef};
use crate::utils::{apply_background_to_line, visible_width};

struct RenderCache {
    child_lines: Vec<JsString>,
    width: usize,
    bg_sample: Option<JsString>,
    lines: Vec<JsString>,
}

pub struct BoxComponent {
    children: Vec<ComponentRef>,
    padding_x: usize,
    padding_y: usize,
    bg_fn: Option<StyleFn>,
    cache: Option<RenderCache>,
}

impl Default for BoxComponent {
    fn default() -> Self {
        Self::new(1, 1, None)
    }
}

impl BoxComponent {
    pub fn new(padding_x: usize, padding_y: usize, bg_fn: Option<StyleFn>) -> Self {
        Self {
            children: Vec::new(),
            padding_x,
            padding_y,
            bg_fn,
            cache: None,
        }
    }

    pub fn children(&self) -> &[ComponentRef] {
        &self.children
    }

    pub fn add_child(&mut self, component: ComponentRef) {
        self.children.push(component);
        self.cache = None;
    }

    pub fn remove_child(&mut self, component: &ComponentRef) {
        let Some(index) = self.children.iter().position(|child| Rc::ptr_eq(child, component)) else {
            return;
        };
        self.children.remove(index);
        self.cache = None;
    }

    pub fn clear(&mut self) {
        self.children.clear();
        self.cache = None;
    }

    pub fn set_bg_fn(&mut self, bg_fn: Option<StyleFn>) {
        self.bg_fn = bg_fn;
    }

    /// Child lines indented by `padding_x` between `padding_y` blank rows, all background-filled.
    fn frame_lines(&self, child_lines: &[JsString], padding_x: usize, width: usize) -> Vec<JsString> {
        let blank_rows = || std::iter::repeat_with(|| self.apply_bg(&JsString::default(), width)).take(self.padding_y);
        let left_pad = JsString::from(" ".repeat(padding_x));
        let content = child_lines
            .iter()
            .map(|line| self.apply_bg(&(left_pad.clone() + line), width));
        blank_rows().chain(content).chain(blank_rows()).collect()
    }

    fn apply_bg(&self, line: &JsString, width: usize) -> JsString {
        let padding_needed = width.saturating_sub(visible_width(line));
        let padded = line.clone() + " ".repeat(padding_needed);
        match &self.bg_fn {
            Some(bg_fn) => apply_background_to_line(&padded, width, |text| bg_fn(text)),
            None => padded,
        }
    }
}

impl Component for BoxComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        if self.children.is_empty() {
            return Vec::new();
        }

        let padding_x = self.padding_x.min(width.saturating_sub(1) / 2);
        let content_width = width.saturating_sub(padding_x * 2).max(1);
        let mut child_lines = Vec::new();
        for child in &self.children {
            child_lines.extend(child.borrow_mut().render(content_width));
        }
        if child_lines.is_empty() {
            return Vec::new();
        }

        let bg_sample = self.bg_fn.as_ref().map(|bg_fn| bg_fn(&JsString::from("test")));
        if let Some(cache) = &self.cache
            && cache.width == width
            && cache.bg_sample.as_ref() == bg_sample.as_ref()
            && cache.child_lines == child_lines
        {
            return cache.lines.clone();
        }

        let result = self.frame_lines(&child_lines, padding_x, width);
        self.cache = Some(RenderCache {
            child_lines,
            width,
            bg_sample,
            lines: result.clone(),
        });
        result
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.cache = None;
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
