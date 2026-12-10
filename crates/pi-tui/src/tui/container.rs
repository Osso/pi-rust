use super::*;

/// Container of child components.
#[derive(Default)]
pub struct Container {
    children: Vec<ComponentRef>,
}

pub(super) type ListenerHandles<T> = RefCell<HashMap<usize, Weak<T>>>;

// Insertion IDs order live dispatch; unsubscribe handles retain callback identity.
pub(super) fn register_listener<T: ?Sized>(
    listeners: &RefCell<Vec<(usize, Rc<T>)>>,
    handles: &ListenerHandles<T>,
    next_id: &Cell<usize>,
    listener: Rc<T>,
) -> usize {
    let mut listeners = listeners.borrow_mut();
    if let Some((id, _)) = listeners
        .iter()
        .find(|(_, registered)| Rc::ptr_eq(registered, &listener))
    {
        return *id;
    }
    let id = next_id.get();
    next_id.set(id + 1);
    handles.borrow_mut().insert(id, Rc::downgrade(&listener));
    listeners.push((id, listener));
    id
}

pub(super) fn remove_listener<T: ?Sized>(
    listeners: &RefCell<Vec<(usize, Rc<T>)>>,
    handles: &ListenerHandles<T>,
    id: usize,
) {
    let Some(listener) = handles.borrow().get(&id).and_then(Weak::upgrade) else {
        return;
    };
    listeners
        .borrow_mut()
        .retain(|(_, registered)| !Rc::ptr_eq(registered, &listener));
}

pub(super) fn next_listener<T: ?Sized>(
    listeners: &RefCell<Vec<(usize, Rc<T>)>>,
    previous_id: Option<usize>,
) -> Option<(usize, Rc<T>)> {
    listeners
        .borrow()
        .iter()
        .find(|(id, _)| previous_id.is_none_or(|previous| *id > previous))
        .cloned()
}

impl Container {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_children(children: Vec<ComponentRef>) -> Self {
        Self { children }
    }

    pub fn add_child(&mut self, component: ComponentRef) {
        self.children.push(component);
    }

    /// Insert a child at `index`, clamped to the current length.
    pub fn insert_child(&mut self, index: usize, component: ComponentRef) {
        let index = index.min(self.children.len());
        self.children.insert(index, component);
    }

    pub fn remove_child(&mut self, component: &ComponentRef) {
        if let Some(index) = self.children.iter().position(|child| same_component(child, component)) {
            self.children.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.children.clear();
    }

    pub fn children(&self) -> &[ComponentRef] {
        &self.children
    }

    pub fn render_children(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = Vec::new();
        for child in &self.children {
            lines.extend(child.borrow_mut().render(width));
        }
        lines
    }

    pub fn invalidate_children(&mut self) {
        for child in &self.children {
            child.borrow_mut().invalidate();
        }
    }
}

impl Component for Container {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.render_children(width)
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.invalidate_children();
    }

    fn as_container(&self) -> Option<&Container> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
