use crate::shared_tui_virtual_terminal as virtual_terminal;

use pi_coding_agent::modes::interactive::components::render_region_container::RenderRegionContainer;
use pi_js_compat::js_json::JsString;
use pi_tui::tui::{RenderRegionRect, TuiExt, TuiRenderer, component};
use pi_tui::{Component, RootCompositor, RootCompositorOptions, RootLayoutEntry};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct Line {
    text: Rc<RefCell<JsString>>,
    renders: Rc<Cell<usize>>,
    disposed: Rc<Cell<usize>>,
}
impl Component for Line {
    fn render(&mut self, _: usize) -> Vec<JsString> {
        self.renders.set(self.renders.get() + 1);
        vec![self.text.borrow().clone()]
    }
    fn dispose(&mut self) {
        self.disposed.set(self.disposed.get() + 1);
    }
}

struct Shared(Rc<RefCell<RenderRegionContainer>>);
impl Component for Shared {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.0.borrow_mut().render(width)
    }
}

#[test]
fn scoped_chat_updates_do_not_render_neighbors_and_retire_once() {
    let (terminal, handle) = virtual_terminal::concrete(24, 8);
    let tui = TuiRenderer::new(handle);
    let region = Rc::new(RefCell::new(RenderRegionContainer::new({
        let tui = tui.clone();
        Rc::new(move |child| tui.create_render_region(child))
    })));
    let text = Rc::new(RefCell::new(JsString::from("before")));
    let renders = Rc::new(Cell::new(0));
    let disposed = Rc::new(Cell::new(0));
    let child = component(Line {
        text: text.clone(),
        renders: renders.clone(),
        disposed: disposed.clone(),
    });
    region.borrow_mut().add_child(child.clone());
    assert!(!region.borrow_mut().request_child_render(&child).unwrap());
    region.borrow_mut().track_scoped_child(child.clone());
    assert!(!region.borrow_mut().request_child_render(&child).unwrap());
    let neighbor_renders = Rc::new(Cell::new(0));
    let neighbor = component(Line {
        text: Rc::new(RefCell::new("neighbor".into())),
        renders: neighbor_renders.clone(),
        disposed: Rc::new(Cell::new(0)),
    });
    let placed = region.clone();
    tui.add_child(component(RootCompositor::new(RootCompositorOptions {
        get_height: Rc::new(|| 8),
        flow: vec![
            RootLayoutEntry::new(component(Shared(region.clone())))
                .with_on_layout(Rc::new(move |rect| placed.borrow_mut().place(rect))),
            RootLayoutEntry::new(neighbor),
        ],
        bottom: vec![],
    })));
    tui.start().unwrap();
    tui.flush_pending().unwrap();
    terminal.borrow_mut().flush();
    let neighbor_count = neighbor_renders.get();
    *text.borrow_mut() = "after".into();
    assert!(region.borrow_mut().request_child_render(&child).unwrap());
    terminal.borrow_mut().flush();
    assert_eq!(&terminal.borrow().viewport()[..2], ["after", "neighbor"]);
    assert_eq!(neighbor_renders.get(), neighbor_count);
    region.borrow_mut().place(RenderRegionRect {
        row: 2,
        col: 0,
        width: 24,
        height: 1,
    });
    region.borrow_mut().remove_child(&child);
    assert_eq!(disposed.get(), 1);
    assert!(!region.borrow_mut().request_child_render(&child).unwrap());
    region.borrow_mut().clear();
    assert_eq!(disposed.get(), 1);
    tui.stop().unwrap();
}
