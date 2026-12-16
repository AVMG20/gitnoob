//! An overlay pinned to rows of a code editor: the change card opens under the lines it is
//! about and moves with them as the editor scrolls.
//!
//! It is placed after the editor in the same parent, so by the time it prepaints the editor has
//! laid out this frame's rows and `row_bounds` is current: no frame of lag while scrolling.
use gpui::*;
use gpui_component::input::EditorState;

pub struct RowPinned {
    state: Entity<EditorState>,
    /// Rows `first..=last` (0-based) the overlay belongs to.
    first: usize,
    last: usize,
    /// Under `last` (or above `first` when there is no room below). For a deletion, which sits
    /// between two rows, both are the row after it and the overlay opens on its top edge.
    between: bool,
    /// Line it up under this byte offset (a symbol) instead of the start of the text.
    at: Option<usize>,
    child: AnyElement,
}

pub fn row_pinned(state: Entity<EditorState>, first: usize, last: usize, between: bool, child: impl IntoElement) -> RowPinned {
    RowPinned { state, first, last, between, at: None, child: child.into_any_element() }
}

impl RowPinned {
    pub fn at(mut self, offset: usize) -> Self {
        self.at = Some(offset);
        self
    }
}

pub struct Layout {
    child: LayoutId,
}

impl Element for RowPinned {
    type RequestLayoutState = Layout;
    /// Whether the rows are on screen: off screen the overlay is not drawn.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Layout) {
        let child = self.child.request_layout(window, cx);
        let style = Style { position: Position::Absolute, display: Display::Flex, ..Style::default() };
        (window.request_layout(style, [child], cx), Layout { child })
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, layout: &mut Layout, window: &mut Window, cx: &mut App) -> bool {
        let st = self.state.read(cx);
        let view = st.input_bounds();
        let text_left = view.left() + st.line_number_width() + px(4.);
        let first = st.row_bounds(self.first);
        let last = st.row_bounds(self.last);
        let size = window.layout_bounds(layout.child).size;
        let (below, above) = if self.between {
            let y = first.map(|b| b.top());
            (y, y)
        } else {
            (last.map(|b| b.bottom()), first.map(|b| b.top()))
        };
        // The rows the card is about have to be in view; once they scroll away it hides.
        let in_view = |y: Pixels| y >= view.top() && y <= view.bottom();
        let top = match (below.filter(|&y| in_view(y)), above.filter(|&y| in_view(y))) {
            (Some(y), _) if y + size.height <= view.bottom() => y,
            (_, Some(y)) if y - size.height >= view.top() => y - size.height,
            (Some(y), _) | (_, Some(y)) => y.min(view.bottom() - size.height).max(view.top()),
            (None, None) => return false
        };
        // Under the symbol when there is one, kept inside the editor.
        let left = self.at.and_then(|o| st.range_to_bounds(&(o..o))).map_or(text_left, |b| b.left() - px(12.));
        let left = left.min(view.right() - size.width - px(12.)).max(text_left);
        let offset = point(left, top) - bounds.origin;
        window.with_element_offset(offset, |window| self.child.prepaint(window, cx));
        true
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut Layout, visible: &mut bool, window: &mut Window, cx: &mut App) {
        if *visible {
            self.child.paint(window, cx);
        }
    }
}
