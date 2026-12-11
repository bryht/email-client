//! Patch: `title` tooltips. Upstream doesn't show them, so icon buttons give no hint of what
//! they do.
//!
//! As in browsers, a tooltip appears when the pointer rests on an element with a `title` (or
//! inside one) for a moment, and goes away when the pointer leaves it, a button is pressed, a key
//! is pressed or the page scrolls. The tooltip is laid out here and painted by blitz-paint on top
//! of the document.

use crate::node::TextBrush;
use crate::{BaseDocument, NodeId, stylo_to_parley};
use markup5ever::local_name;
use parley::{PlainEditor, StyleProperty};
use std::time::Duration;
use web_time::Instant;

/// How long the pointer has to rest before the tooltip appears.
const DELAY: Duration = Duration::from_millis(500);
/// Tooltip text size, and the width at which its text wraps, in CSS pixels.
pub const FONT_SIZE: f32 = 12.0;
const MAX_WIDTH: f32 = 360.0;

pub struct Tooltip {
    /// The element whose `title` is shown.
    pub(crate) node: NodeId,
    /// Pointer position (client coordinates, CSS pixels) to place the tooltip at.
    pub pointer: taffy::Point<f32>,
    since: Instant,
    /// The laid-out text, once the delay has passed and the tooltip is shown.
    pub text: Option<Box<PlainEditor<TextBrush>>>,
}

impl Tooltip {
    /// The element whose `title` is shown.
    pub fn node(&self) -> NodeId {
        self.node
    }
}

impl BaseDocument {
    /// The element whose title a tooltip at `node_id` would show: the node or its nearest
    /// ancestor with a non-empty `title` attribute.
    fn titled_ancestor(&self, node_id: NodeId) -> Option<NodeId> {
        let mut current = Some(node_id);
        while let Some(id) = current {
            let node = self.nodes.get(id)?;
            // The pointer is inside an embedded document (an iframe): as in browsers, the
            // frame's own title is not shown there.
            if node.subdoc().is_some() {
                return None;
            }
            if let Some(title) = node.attr(local_name!("title")) {
                // An empty title hides an ancestor's tooltip, as in browsers.
                return (!title.trim().is_empty()).then_some(id);
            }
            current = node.parent;
        }
        None
    }

    /// Start, keep or drop the tooltip after the hovered node or the pointer changed.
    pub(crate) fn update_tooltip(&mut self) {
        let titled = self.hover_node_id.and_then(|id| self.titled_ancestor(id));
        let pointer = self.last_client_pointer_position;
        match (titled, pointer, &mut self.tooltip) {
            (Some(node), Some(pointer), Some(tooltip)) if tooltip.node == node => {
                // Until it appears, the tooltip follows the pointer and waits for it to rest.
                // (Hover is also refreshed after layout and scrolling without the pointer moving.)
                if tooltip.text.is_none() && tooltip.pointer != pointer {
                    tooltip.pointer = pointer;
                    tooltip.since = Instant::now();
                    self.shell_provider.request_redraw();
                }
            }
            (Some(node), Some(pointer), _) if self.tooltip_dismissed != Some(node) => {
                self.tooltip = Some(Tooltip {
                    node,
                    pointer,
                    since: Instant::now(),
                    text: None,
                });
                self.shell_provider.request_redraw();
            }
            _ => {
                if self
                    .tooltip
                    .take()
                    .is_some_and(|tooltip| tooltip.text.is_some())
                {
                    self.shell_provider.request_redraw();
                }
                if titled != self.tooltip_dismissed {
                    self.tooltip_dismissed = None;
                }
            }
        }
    }

    /// Hide the tooltip until the pointer moves to another element (pressing a button or key,
    /// or scrolling).
    pub(crate) fn dismiss_tooltip(&mut self) {
        if let Some(tooltip) = self.tooltip.take() {
            self.tooltip_dismissed = Some(tooltip.node);
            if tooltip.text.is_some() {
                self.shell_provider.request_redraw();
            }
        }
    }

    /// Whether a tooltip is waiting for the pointer to rest (the frame loop has to keep running).
    pub(crate) fn tooltip_pending(&self) -> bool {
        self.tooltip
            .as_ref()
            .is_some_and(|tooltip| tooltip.text.is_none())
    }

    /// The tooltip to paint, if one is showing.
    pub fn tooltip(&self) -> Option<&Tooltip> {
        self.tooltip
            .as_ref()
            .filter(|tooltip| tooltip.text.is_some())
    }

    /// Show the tooltip once the pointer has rested long enough. Called while resolving.
    pub(crate) fn resolve_tooltip(&mut self) {
        let Some(tooltip) = &self.tooltip else {
            return;
        };
        if tooltip.text.is_some() || tooltip.since.elapsed() < DELAY {
            return;
        }
        let node_id = tooltip.node;
        let Some(title) = self
            .nodes
            .get(node_id)
            .and_then(|node| node.attr(local_name!("title")))
            .map(|title| title.replace("\r\n", "\n"))
        else {
            self.tooltip = None;
            return;
        };
        // The tooltip uses the document's font, at a fixed size.
        let mut style = self
            .try_root_element()
            .and_then(|root| {
                root.primary_styles()
                    .map(|s| stylo_to_parley::style(root.id, &s))
            })
            .unwrap_or_default();
        style.font_size = FONT_SIZE;
        let scale = self.viewport.scale_f64() as f32;
        let mut editor = Box::new(PlainEditor::new(FONT_SIZE));
        editor.set_text(&title);
        editor.set_scale(scale);
        editor.set_width(Some(MAX_WIDTH * scale));
        let styles = editor.edit_styles();
        styles.insert(StyleProperty::FontFamily(style.font_family.clone()));
        styles.insert(StyleProperty::FontSize(FONT_SIZE));
        styles.insert(StyleProperty::LineHeight(
            parley::LineHeight::FontSizeRelative(1.35),
        ));
        // The document node has no styles, so the text takes no decoration from the page.
        styles.insert(StyleProperty::Brush(TextBrush::from_id(
            self.root_node().id,
        )));
        editor.refresh_layout(&mut self.font_ctx.lock().unwrap(), &mut self.layout_ctx);
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.text = Some(editor);
        }
    }
}
