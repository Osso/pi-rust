use super::*;

#[derive(Debug, Default)]
pub(crate) struct FixedCellState {
    pub(crate) row: Option<i64>,
    pub(crate) col: Option<i64>,
    pub(crate) value: JsString,
    pub(crate) disposed: bool,
}

/// Handle for updating one terminal cell without re-rendering the tree.
#[derive(Clone)]
pub struct FixedCell {
    pub(crate) state: Rc<RefCell<FixedCellState>>,
    pub(crate) writer: FixedCellWriter,
}

#[derive(Clone)]
pub(crate) enum FixedCellWriter {
    Immediate(Weak<TuiRenderer>),
}

impl FixedCell {
    pub fn place(&self, row: i64, col: i64) {
        let mut state = self.state.borrow_mut();
        if state.disposed {
            return;
        }
        state.row = Some(row);
        state.col = Some(col);
    }

    pub fn clear(&self) {
        let mut state = self.state.borrow_mut();
        state.row = None;
        state.col = None;
    }

    pub fn update(&self, value: impl Into<JsString>) -> bool {
        let value = value.into();
        {
            let mut state = self.state.borrow_mut();
            if state.disposed {
                return false;
            }
            state.value = value;
        }
        match &self.writer {
            FixedCellWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.write_fixed_cell(&self.state),
                None => false,
            },
        }
    }

    pub fn dispose(&self) {
        let mut state = self.state.borrow_mut();
        state.disposed = true;
        drop(state);
        let owner = match &self.writer {
            FixedCellWriter::Immediate(renderer) => renderer.upgrade().map(|renderer| renderer.base.clone()),
        };
        if let Some(base) = owner {
            base.unregister_fixed_cell(&self.state);
        }
    }
}

#[derive(Default)]
pub(crate) struct RenderRegionState {
    pub(crate) component: Option<ComponentRef>,
    pub(crate) rect: Option<RenderRegionRect>,
    pub(crate) flow_layout: Option<FlowRenderRegionLayout>,
    pub(crate) generation: Option<u64>,
    pub(crate) components: Vec<ComponentRef>,
    pub(crate) disposed: bool,
}

pub(crate) type RenderRegionStateRef = Rc<RefCell<RenderRegionState>>;

/// Full-width region whose contents can be rewritten without a root render.
pub struct RenderRegion {
    pub(crate) state: RenderRegionStateRef,
    pub(crate) writer: RegionWriter,
}

pub(crate) enum RegionWriter {
    Immediate(Weak<TuiRenderer>),
}

impl RenderRegion {
    pub fn place(&self, rect: RenderRegionRect) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.place_render_region(&self.state, rect);
                }
            }
        }
    }

    pub fn clear(&self) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.clear_render_region(&self.state);
                }
            }
        }
    }

    /// Attempt a partial update without scheduling a root render on failure.
    pub fn try_render(&self) -> Result<bool, CallbackError> {
        match &self.writer {
            RegionWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.try_render_region(&self.state),
                None => Ok(false),
            },
        }
    }

    pub fn request_render(&self) -> Result<bool, CallbackError> {
        match &self.writer {
            RegionWriter::Immediate(renderer) => match renderer.upgrade() {
                Some(renderer) => renderer.request_render_region(&self.state),
                None => Ok(false),
            },
        }
    }

    pub fn dispose(&self) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.dispose_render_region(&self.state);
                }
            }
        }
    }
}

/// Flow render region with viewport-relative bottom tracking.
pub struct FlowRenderRegion {
    pub(crate) state: RenderRegionStateRef,
    pub(crate) writer: RegionWriter,
}

impl FlowRenderRegion {
    pub fn place(&self, layout: FlowRenderRegionLayout) {
        match &self.writer {
            RegionWriter::Immediate(renderer) => {
                if let Some(renderer) = renderer.upgrade() {
                    renderer.place_flow_render_region(&self.state, layout);
                }
            }
        }
    }

    fn as_render_region(&self) -> RenderRegion {
        RenderRegion {
            state: Rc::clone(&self.state),
            writer: match &self.writer {
                RegionWriter::Immediate(renderer) => RegionWriter::Immediate(renderer.clone()),
            },
        }
    }

    pub fn clear(&self) {
        self.as_render_region().clear();
    }

    pub fn request_render(&self) -> Result<bool, CallbackError> {
        self.as_render_region().request_render()
    }

    pub fn dispose(&self) {
        self.as_render_region().dispose();
    }
}
