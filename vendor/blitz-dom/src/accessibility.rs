use crate::{
    BaseDocument, ElementData, Node as BlitzDomNode, NodeData, NodeId as BlitzDomNodeId,
    ScrollBehavior, ScrollLogicalPosition, local_name,
};
use accesskit::{
    Action, ActionRequest, Affine, Node as AccessKitNode, NodeId, Rect, Role, TreeId, TreeInfo,
    TreeUpdate, Vec2,
};
use style::properties::longhands::visibility;
use stylo_taffy::CopyStyleGetters;

/// Bit set in the low half of an AccessKit id for the text run that carries the
/// current value of a text input (inputs have no DOM text node of their own).
const VALUE_RUN: u64 = 1 << 31;

impl BaseDocument {
    pub fn build_accessibility_tree(&self) -> TreeUpdate {
        let mut window = AccessKitNode::new(Role::Window);
        // Bounds are in CSS pixels; the platform adapters expect physical pixels.
        let scale = self.viewport.scale() as f64;
        if scale != 1.0 {
            window.set_transform(Affine::scale(scale));
        }
        let mut nodes = Vec::new();
        self.push_accessibility_nodes(0, Vec2::ZERO, &mut window, &mut nodes);
        nodes.push((NodeId(u64::MAX), window));

        // A focused node can be left out of the tree (hidden, or removed but not yet blurred);
        // AccessKit panics when the focus names a node it was not given, so fall back to the window.
        let focus = self
            .focus_node_id
            .map(|id| accessibility_id(0, id))
            .filter(|focus| nodes.iter().any(|(id, _)| id == focus))
            .unwrap_or(NodeId(u64::MAX));
        let tree = TreeInfo::new(NodeId(u64::MAX));
        TreeUpdate {
            tree_id: TreeId::ROOT,
            nodes,
            tree: Some(tree),
            focus,
        }
    }

    /// Adds this document's nodes to `out`, attaching its root to `root_parent`.
    ///
    /// `ns` keeps the ids of a sub-document apart from those of the document hosting it, and
    /// `origin` is the position of the document's viewport within the top-level viewport.
    fn push_accessibility_nodes(
        &self,
        ns: u64,
        origin: Vec2,
        root_parent: &mut AccessKitNode,
        out: &mut Vec<(NodeId, AccessKitNode)>,
    ) {
        let mut nodes = std::collections::HashMap::new();
        let mut hidden_nodes = std::collections::HashSet::new();
        let mut labelled_by_nodes = Vec::new();
        let mut described_by_nodes = Vec::new();

        self.visit(|node_id, node| {
            if node.is_hidden_from_accessibility_tree()
                || node
                    .parent
                    .map(|p| hidden_nodes.contains(&p))
                    .unwrap_or(false)
            {
                hidden_nodes.insert(node_id);
                return;
            }
            let parent = node
                .parent
                .and_then(|parent_id| nodes.get_mut(&parent_id))
                .map(|(_, parent)| parent)
                .unwrap_or(&mut *root_parent);
            let (id, builder) = self.build_accessibility_node(node, parent, ns, origin, out);

            if node.attr(local_name!("aria-labelledby")).is_some() {
                labelled_by_nodes.push(node_id);
            }
            if node.attr(local_name!("aria-describedby")).is_some() {
                described_by_nodes.push(node_id);
            }
            nodes.insert(node_id, (id, builder));
        });

        let mut label = FlatText::default();
        for node_id in labelled_by_nodes {
            let Some(id_refs) = self.nodes[node_id].attr(local_name!("aria-labelledby")) else {
                continue;
            };
            let Some((id, mut builder)) = nodes.remove(&node_id) else {
                continue;
            };
            let mut has_target = false;
            label.clear();
            for target in self.referenced_dom_ids_to_node_ids(id_refs) {
                if !has_target {
                    builder.clear_labelled_by();
                    has_target = true;
                }
                if target == node_id || nodes.contains_key(&target) {
                    builder.push_labelled_by(accessibility_id(ns, target));
                }
                self.nodes[target].write_text_alternative(&mut label);
                label.break_word();
            }
            if !label.text.is_empty() {
                builder.set_label(label.text.as_str());
            }
            nodes.insert(node_id, (id, builder));
        }

        for node_id in described_by_nodes {
            let Some(id_refs) = self.nodes[node_id].attr(local_name!("aria-describedby")) else {
                continue;
            };
            let Some((id, mut builder)) = nodes.remove(&node_id) else {
                continue;
            };
            for target in self.referenced_dom_ids_to_node_ids(id_refs) {
                if target == node_id || nodes.contains_key(&target) {
                    builder.push_described_by(accessibility_id(ns, target));
                }
            }
            nodes.insert(node_id, (id, builder));
        }

        // Sub-documents (e.g. `<iframe>`s and custom embedded documents) are separate
        // documents: hang their trees under the element that hosts them.
        let mut hosts: Vec<_> = self.sub_document_nodes.iter().copied().collect();
        hosts.sort_unstable();
        for host_id in hosts {
            let Some((id, mut builder)) = nodes.remove(&host_id) else {
                continue;
            };
            let host = &self.nodes[host_id];
            if let (Some(sub_doc), Some(rect)) =
                (host.subdoc(), self.get_client_bounding_rect(host_id))
            {
                let layout = host.final_layout();
                let content = Vec2::new(
                    rect.x + (layout.border.left + layout.padding.left) as f64,
                    rect.y + (layout.border.top + layout.padding.top) as f64,
                );
                let child_ns = (((ns >> 32)
                    .wrapping_mul(31)
                    .wrapping_add(host_id.as_u64() + 1))
                    & 0x7fff_ffff)
                    << 32;
                sub_doc.inner().push_accessibility_nodes(
                    child_ns,
                    origin + content,
                    &mut builder,
                    out,
                );
            }
            nodes.insert(host_id, (id, builder));
        }

        out.extend(nodes.into_values());
    }

    /// The `<label>` that labels a form control: the one naming it with `for`, else the
    /// nearest ancestor `<label>`.
    fn label_for(&self, node: &BlitzDomNode) -> Option<&BlitzDomNode> {
        if let Some(id) = node.attr(local_name!("id")) {
            let by_for = self.nodes.iter().find(|(_, candidate)| {
                candidate
                    .data
                    .is_element_with_tag_name(&local_name!("label"))
                    && candidate.attr(local_name!("for")) == Some(id)
            });
            if let Some((_, label)) = by_for {
                return Some(label);
            }
        }
        let mut ancestor = node.parent;
        while let Some(id) = ancestor {
            let candidate = &self.nodes[id];
            if candidate
                .data
                .is_element_with_tag_name(&local_name!("label"))
            {
                return Some(candidate);
            }
            ancestor = candidate.parent;
        }
        None
    }

    fn referenced_dom_ids_to_node_ids<'a>(
        &'a self,
        nodes_reference: &'a str,
    ) -> impl Iterator<Item = BlitzDomNodeId> + 'a {
        nodes_reference
            .split_ascii_whitespace()
            .filter_map(|dom_id| self.nodes_to_id.get(dom_id)?.first().copied())
    }

    fn build_accessibility_node(
        &self,
        node: &BlitzDomNode,
        parent: &mut AccessKitNode,
        ns: u64,
        origin: Vec2,
        out: &mut Vec<(NodeId, AccessKitNode)>,
    ) -> (NodeId, AccessKitNode) {
        let id = accessibility_id(ns, node.id);

        let mut builder = AccessKitNode::default();
        if node.parent.is_none() {
            // The root of a sub-document sits inside an element of the hosting document.
            builder.set_role(if ns == 0 {
                Role::Window
            } else {
                Role::GenericContainer
            })
        } else if let Some(element_data) = node.element_data() {
            let name = element_data.name.local.to_string();
            let role_attr = element_data.attr(local_name!("role"));

            // TODO: The roles of elements with strong native semantics cannot be overridden; see
            // https://www.w3.org/TR/wai-aria-1.2/#host_general_conflict.
            let role = role_attr
                .and_then(role_from_name)
                .or_else(|| role_from_element_data(element_data))
                .unwrap_or(Role::Unknown);

            builder.set_role(role);

            // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
            if element_data.attr(local_name!("aria-hidden")) == Some("true") {
                builder.set_hidden();
            }

            if let Some(aria_expanded) = element_data.attr(local_name!("aria-expanded"))
                && let Ok(aria_expanded) = aria_expanded.parse()
            {
                builder.set_expanded(aria_expanded);
            }

            // 补丁：表单控件的 HTML disabled 属性同样要报告为不可用。
            let disabled_control = matches!(
                element_data.name.local.as_ref(),
                "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup" | "option"
            ) && element_data.attr(local_name!("disabled")).is_some();
            if disabled_control || element_data.attr(local_name!("aria-disabled")) == Some("true") {
                builder.set_disabled();
            }

            if let Some(aria_selected) = element_data.attr(local_name!("aria-selected"))
                && let Ok(aria_selected) = aria_selected.parse()
            {
                builder.set_selected(aria_selected);
            }

            // 补丁：提示区域是实时区域，内容出现或改变时读屏会读出来（与浏览器相同）。
            match element_data.attr(local_name!("aria-live")) {
                Some("polite") => builder.set_live(accesskit::Live::Polite),
                Some("assertive") => builder.set_live(accesskit::Live::Assertive),
                Some("off") => {}
                _ if role == Role::Status => builder.set_live(accesskit::Live::Polite),
                _ if role == Role::Alert => builder.set_live(accesskit::Live::Assertive),
                _ => {}
            }

            if let Some(aria_label) = element_data.attr(local_name!("aria-label")) {
                builder.set_label(aria_label);
            } else if is_labelable(&name)
                && let Some(label) = self.label_for(node)
            {
                // https://html.spec.whatwg.org/multipage/forms.html#the-label-element
                let mut text = FlatText::default();
                label.write_label_text(&mut text);
                if !text.text.is_empty() {
                    builder.set_label(text.text);
                }
            } else if name_from_content(role) {
                // https://www.w3.org/TR/accname-1.2/#comp_name_from_content
                let mut content = FlatText::default();
                node.write_flat_text_content(&mut content);
                if !content.text.is_empty() {
                    builder.set_label(content.text);
                } else if let Some(title) = element_data.attr(local_name!("title")) {
                    builder.set_label(title);
                }
            } else if let Some(title) = element_data.attr(local_name!("title")) {
                // 补丁：没有其他名称时按 title 取名（accname 第 2I 步），例如来信正文的子文档。
                builder.set_label(title);
            }
            if role == Role::Link
                && let Some(href) = element_data.attr(local_name!("href"))
            {
                builder.set_url(href);
            }
            // 补丁：声明辅助技术可以执行的操作（Windows 的“调用”、AT-SPI 的 do_action 等），
            // 由 `handle_accessibility_action` 执行。
            if element_data.is_focussable {
                builder.add_action(Action::Focus);
            }
            if !builder.is_disabled() && is_clickable(role) {
                builder.add_action(Action::Click);
            }
            builder.add_action(Action::ScrollIntoView);
            if let Some(aria_description) = element_data.attr(local_name!("aria-description")) {
                builder.set_description(aria_description);
            }
            if let Some(aria_level) = element_data.attr(local_name!("aria-level"))
                && let Ok(aria_level) = aria_level.parse::<usize>()
                // Accesskit levels are 0-based, while ARIA levels are 1-based
                // See https://docs.rs/accesskit/latest/accesskit/struct.Node.html#method.level
                && let Some(aria_level) = aria_level.checked_sub(1)
            {
                builder.set_level(aria_level);
            } else if let Some(default_level) = default_level_for_tag(&name) {
                builder.set_level(default_level);
            } else if let Some(default_level) = default_level_for_role(role) {
                builder.set_level(default_level);
            }

            builder.set_html_tag(name);

            if let Some(rect) = self.get_client_bounding_rect(node.id) {
                builder.set_bounds(Rect::new(
                    origin.x + rect.x,
                    origin.y + rect.y,
                    origin.x + rect.x + rect.width,
                    origin.y + rect.y + rect.height,
                ));
            }

            // A text input's value lives in its editor rather than in a text node: expose it
            // as a text run so that assistive technology can read it.
            if let Some(input) = element_data.text_input_data() {
                let value = input.editor.text().to_string();
                let run_id = NodeId(id.0 | VALUE_RUN);
                let mut run = AccessKitNode::new(Role::TextRun);
                run.set_character_lengths(character_lengths(&value));
                run.set_value(value.as_str());
                builder.set_value(value);
                builder.push_child(run_id);
                out.push((run_id, run));
            }
        } else if node.is_text_node() {
            let text = node.text_content();
            builder.set_role(Role::TextRun);
            builder.set_character_lengths(character_lengths(&text));
            builder.set_value(text);
            parent.push_labelled_by(id)
        }

        parent.push_child(id);

        (id, builder)
    }
}

/// Elements that a `<label>` can name.
fn is_labelable(name: &str) -> bool {
    matches!(
        name,
        "input" | "select" | "textarea" | "meter" | "output" | "progress"
    )
}

/// Roles whose accessible name may come from their content, when no `aria-label` names them.
fn name_from_content(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Cell
            | Role::CheckBox
            | Role::ColumnHeader
            | Role::DisclosureTriangle
            | Role::Heading
            | Role::Link
            | Role::ListBoxOption
            | Role::MenuItem
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
            | Role::RadioButton
            | Role::RowHeader
            | Role::Tab
            | Role::Tooltip
            | Role::TreeItem
            // 补丁：提示区域（role=status/alert）按内容取名，读屏和测试才能读到其中的文字。
            | Role::Status
            | Role::Alert
    )
}

/// 补丁：辅助技术“激活”时当作点击的角色。
fn is_clickable(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::DefaultButton
            | Role::Link
            | Role::CheckBox
            | Role::RadioButton
            | Role::Switch
            | Role::ComboBox
            | Role::MenuItem
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
            | Role::Tab
            | Role::ListBoxOption
            | Role::TreeItem
            | Role::DisclosureTriangle
    )
}

/// 补丁：把目标在 `start..start + size` 之内露出来要滚动的距离（`block: "nearest"`）。
fn nearest_scroll_delta(start: f64, size: f64, target_start: f64, target_size: f64) -> f64 {
    let end = start + size;
    let target_end = target_start + target_size;
    if (target_start >= start && target_end <= end) || (target_start <= start && target_end >= end)
    {
        0.0
    } else if target_start < start || target_size > size {
        target_start - start
    } else {
        target_end - end
    }
}

impl BaseDocument {
    /// Patch: carry out an action requested by assistive technology. Upstream's shell ignored
    /// these requests, so a screen reader could not activate a button, move focus to a control
    /// or scroll one into view. Returns whether anything changed; events it queues (such as
    /// `click`) are dispatched by the next poll.
    pub fn handle_accessibility_action(&mut self, request: &ActionRequest) -> bool {
        let Some(node_id) = self.accessibility_target(request.target_node) else {
            return false;
        };
        match request.action {
            Action::Click => {
                let disabled = self.nodes[node_id].attr(local_name!("disabled")).is_some()
                    || self.nodes[node_id].attr(local_name!("aria-disabled")) == Some("true");
                if disabled || self.is_inert(node_id) {
                    return false;
                }
                self.scroll_node_into_view(node_id);
                self.queue_ua_event(
                    node_id,
                    blitz_traits::events::DomEventData::Click(crate::events::synthetic_click(
                        Default::default(),
                    )),
                );
                self.shell_provider.request_redraw();
                true
            }
            Action::Focus => {
                if !self.set_focus_to(node_id) {
                    return false;
                }
                self.scroll_node_into_view(node_id);
                true
            }
            Action::Blur if self.focus_node_id == Some(node_id) => {
                self.clear_focus();
                true
            }
            Action::ScrollIntoView => {
                self.scroll_node_into_view(node_id);
                true
            }
            _ => false,
        }
    }

    /// Patch: the node an AccessKit id names (see `push_accessibility_nodes`). A node inside a
    /// sub-document resolves to the element hosting that sub-document.
    fn accessibility_target(&self, id: NodeId) -> Option<BlitzDomNodeId> {
        if id.0 == u64::MAX {
            return None;
        }
        let node_id = BlitzDomNodeId::from_u64(id.0 & !VALUE_RUN);
        if self.nodes.get(node_id).is_some() {
            return Some(node_id);
        }
        // Sub-document ids carry the host's namespace in their high half.
        self.sub_document_nodes.iter().copied().find(|host| {
            let ns = ((host.as_u64() + 1) & 0x7fff_ffff) << 32;
            id.0 & 0xffff_ffff_0000_0000 == ns
        })
    }

    /// Patch: scroll each scroll container around `node_id`, then the viewport, just enough
    /// that the node is visible, like `element.scrollIntoView({block: "nearest"})`. Upstream's
    /// `scroll_into_view` only scrolls the viewport.
    pub fn scroll_node_into_view(&mut self, node_id: BlitzDomNodeId) {
        let mut ancestor = self.nodes.get(node_id).and_then(|node| node.parent);
        while let Some(id) = ancestor {
            let container = &self.nodes[id];
            ancestor = container.parent;
            if !container.is_scroll_container() {
                continue;
            }
            let layout = *container.final_layout();
            let (Some(target), Some(rect)) = (
                self.get_client_bounding_rect(node_id),
                self.get_client_bounding_rect(id),
            ) else {
                continue;
            };
            let left = rect.x + layout.border.left as f64;
            let top = rect.y + layout.border.top as f64;
            let width = (layout.size.width
                - layout.border.left
                - layout.border.right
                - layout.scrollbar_size.width) as f64;
            let height = (layout.size.height
                - layout.border.top
                - layout.border.bottom
                - layout.scrollbar_size.height) as f64;
            let dx = nearest_scroll_delta(left, width, target.x, target.width);
            let dy = nearest_scroll_delta(top, height, target.y, target.height);
            if dx != 0.0 || dy != 0.0 {
                self.scroll_by(id, dx, dy, ScrollBehavior::Instant);
            }
        }
        self.scroll_into_view(
            node_id,
            ScrollBehavior::Instant,
            ScrollLogicalPosition::Nearest,
            ScrollLogicalPosition::Nearest,
        );
    }
}

fn accessibility_id(ns: u64, node_id: BlitzDomNodeId) -> NodeId {
    NodeId(ns | node_id.as_u64())
}

/// UTF-8 length of each character, as AccessKit text runs describe their text.
fn character_lengths(text: &str) -> Vec<u8> {
    text.chars().map(|c| c.len_utf8() as u8).collect()
}

impl BlitzDomNode {
    // https://www.w3.org/TR/wai-aria-1.2/#tree_exclusion
    fn is_hidden_from_accessibility_tree(&self) -> bool {
        // Patch: inert subtrees are hidden from assistive technology, as in browsers.
        if self.attr(local_name!("inert")).is_some() {
            return true;
        }
        self.try_stylo_element_data()
            .as_ref()
            .and_then(|s| s.get())
            .and_then(|s| {
                let style = s.styles.get_primary()?;
                Some(
                    style.get_box().get_display().is_none()
                        || style.clone_visibility() != visibility::computed_value::T::Visible,
                )
            })
            .unwrap_or(false)
    }

    fn write_text_alternative(&self, out: &mut FlatText) {
        match self
            .attr(local_name!("aria-label"))
            .filter(|aria_label| !aria_label.trim_ascii().is_empty())
        {
            Some(aria_label) => out.push(aria_label),
            None => self.write_flat_text_content(out),
        }
    }

    /// A label's text without the content of the form controls inside it.
    fn write_label_text(&self, out: &mut FlatText) {
        match &self.data {
            NodeData::Text(data) => out.push(&data.content),
            NodeData::Element(element) if is_labelable(&element.name.local) => {}
            NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                for &child_id in &self.children {
                    self.with(child_id).write_label_text(out);
                }
            }
            _ => {}
        }
    }

    fn write_flat_text_content(&self, out: &mut FlatText) {
        match &self.data {
            NodeData::Text(data) => out.push(&data.content),
            NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                for &child_id in &self.children {
                    self.with(child_id).write_flat_text_content(out);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct FlatText {
    text: String,
    pending_space: bool,
}

impl FlatText {
    fn push(&mut self, text: &str) {
        for (i, word) in text.split(|c: char| c.is_ascii_whitespace()).enumerate() {
            self.pending_space |= i > 0;
            if word.is_empty() {
                continue;
            }
            if self.pending_space && !self.text.is_empty() {
                self.text.push(' ');
            }
            self.pending_space = false;
            self.text.push_str(word);
        }
    }

    fn break_word(&mut self) {
        self.pending_space = true;
    }

    fn clear(&mut self) {
        self.text.clear();
        self.pending_space = false;
    }
}

fn role_from_name(name: &str) -> Option<Role> {
    match name {
        "alert" => Some(Role::Alert),
        "alertdialog" => Some(Role::AlertDialog),
        "button" => Some(Role::Button),
        "checkbox" => Some(Role::CheckBox),
        "dialog" => Some(Role::Dialog),
        "gridcell" => Some(Role::GridCell),
        "link" => Some(Role::Link),
        "log" => Some(Role::Log),
        "marquee" => Some(Role::Marquee),
        "menuitem" => Some(Role::MenuItem),
        "menuitemcheckbox" => Some(Role::MenuItemCheckBox),
        "menuitemradio" => Some(Role::MenuItemRadio),
        "option" => Some(Role::ListBoxOption),
        "progressbar" => Some(Role::ProgressIndicator),
        "radio" => Some(Role::RadioButton),
        "scrollbar" => Some(Role::ScrollBar),
        "slider" => Some(Role::Slider),
        "spinbutton" => Some(Role::SpinButton),
        "status" => Some(Role::Status),
        "tab" => Some(Role::Tab),
        "tabpanel" => Some(Role::TabPanel),
        "textbox" => Some(Role::TextInput),
        "timer" => Some(Role::Timer),
        "tooltip" => Some(Role::Tooltip),
        "treeitem" => Some(Role::TreeItem),
        "combobox" => Some(Role::ComboBox),
        "grid" => Some(Role::Grid),
        "listbox" => Some(Role::ListBox),
        "menu" => Some(Role::Menu),
        "menubar" => Some(Role::MenuBar),
        "radiogroup" => Some(Role::RadioGroup),
        "tablist" => Some(Role::TabList),
        "tree" => Some(Role::Tree),
        "treegrid" => Some(Role::TreeGrid),
        "article" => Some(Role::Article),
        "columnheader" => Some(Role::ColumnHeader),
        "definition" => Some(Role::Definition),
        "document" => Some(Role::Document),
        "group" => Some(Role::Group),
        "heading" => Some(Role::Heading),
        "img" => Some(Role::Image),
        "list" => Some(Role::List),
        "listitem" => Some(Role::ListItem),
        "math" => Some(Role::Math),
        "note" => Some(Role::Note),
        "region" => Some(Role::Region),
        "row" => Some(Role::Row),
        "rowgroup" => Some(Role::RowGroup),
        "rowheader" => Some(Role::RowHeader),
        "toolbar" => Some(Role::Toolbar),
        "application" => Some(Role::Application),
        "banner" => Some(Role::Banner),
        "complementary" => Some(Role::Complementary),
        "contentinfo" => Some(Role::ContentInfo),
        "form" => Some(Role::Form),
        "main" => Some(Role::Main),
        "navigation" => Some(Role::Navigation),
        "search" => Some(Role::Search),
        _ => None,
    }
}

fn default_level_for_tag(name: &str) -> Option<usize> {
    // Accesskit levels are 0-based, while ARIA levels are 1-based
    // See https://docs.rs/accesskit/latest/accesskit/struct.Node.html#method.level
    match name {
        "h1" => Some(0),
        "h2" => Some(1),
        "h3" => Some(2),
        "h4" => Some(3),
        "h5" => Some(4),
        "h6" => Some(5),
        _ => None,
    }
}

fn default_level_for_role(role: Role) -> Option<usize> {
    match role {
        // ARIA specifies an implicit level of 2 for the heading role. Accesskit levels are 0-based,
        // so this turns into level 1
        Role::Heading => Some(1),
        _ => None,
    }
}

fn role_from_element_data(element_data: &ElementData) -> Option<Role> {
    // <https://www.w3.org/TR/html-aam-1.0/>
    match &*element_data.name.local {
        // Document structure
        "article" => Some(Role::Article),
        "aside" => Some(Role::Complementary),
        "footer" => Some(Role::Footer),
        "header" => Some(Role::Header),
        "main" => Some(Role::Main),
        "nav" => Some(Role::Navigation),
        "search" => Some(Role::Search),
        "section" => Some(Role::Section),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(Role::Heading),
        "p" => Some(Role::Paragraph),
        "blockquote" => Some(Role::Blockquote),
        "figure" => Some(Role::Figure),
        "figcaption" | "caption" => Some(Role::Caption),
        "hr" => Some(Role::Splitter),

        // Grouping
        "ul" | "ol" | "menu" => Some(Role::List),
        "li" => Some(Role::ListItem),
        "dl" => Some(Role::DescriptionList),
        "dt" => Some(Role::Term),
        "dd" => Some(Role::Definition),
        "dialog" => Some(Role::Dialog),
        "fieldset" => Some(Role::Group),
        "form" => Some(Role::Form),
        "div" => Some(Role::GenericContainer),

        // Tables
        "table" => Some(Role::Table),
        "thead" | "tbody" | "tfoot" => Some(Role::RowGroup),
        "tr" => Some(Role::Row),
        "td" => Some(Role::Cell),
        "th" => match element_data.attr(local_name!("scope")) {
            Some("row") | Some("rowgroup") => Some(Role::RowHeader),
            _ => Some(Role::ColumnHeader),
        },

        // Interactive
        // An <a> is only a link when it has an href.
        "a" => match element_data.attr(local_name!("href")) {
            Some(_) => Some(Role::Link),
            None => Some(Role::GenericContainer),
        },
        "button" => Some(Role::Button),
        "label" => Some(Role::Label),
        "legend" => Some(Role::Label),
        "select" => match element_data.attr(local_name!("multiple")) {
            Some(_) => Some(Role::ListBox),
            None => Some(Role::ComboBox),
        },
        "option" => Some(Role::ListBoxOption),
        "textarea" => Some(Role::MultilineTextInput),
        "progress" => Some(Role::ProgressIndicator),
        "meter" => Some(Role::Meter),
        "output" => Some(Role::Status),
        "summary" => Some(Role::DisclosureTriangle),

        // Inline semantics
        "code" => Some(Role::Code),
        "em" => Some(Role::Emphasis),
        "strong" => Some(Role::Strong),
        "mark" => Some(Role::Mark),
        "time" => Some(Role::Time),
        // An empty `alt` marks an image as decorative: it's presentational,
        // as `role="none"` is (https://www.w3.org/TR/html-aam-1.0/#el-img-empty-alt).
        "img" => match element_data.attr(local_name!("alt")) {
            Some("") => Some(Role::GenericContainer),
            _ => Some(Role::Image),
        },
        "iframe" => Some(Role::Iframe),
        // 补丁：子文档的宿主元素（来信正文、写信区）与 iframe 相同。
        "web-view" => Some(Role::Iframe),

        "input" => {
            let ty = element_data.attr(local_name!("type")).unwrap_or("text");
            match ty {
                "button" | "submit" | "reset" => Some(Role::Button),
                "checkbox" => Some(Role::CheckBox),
                "color" => Some(Role::ColorWell),
                "date" => Some(Role::DateInput),
                "datetime-local" => Some(Role::DateTimeInput),
                "email" => Some(Role::EmailInput),
                "number" => Some(Role::NumberInput),
                "password" => Some(Role::PasswordInput),
                "radio" => Some(Role::RadioButton),
                "range" => Some(Role::Slider),
                "search" => Some(Role::SearchInput),
                "tel" => Some(Role::PhoneNumberInput),
                "time" => Some(Role::TimeInput),
                _ => Some(Role::TextInput),
            }
        }
        _ => None,
    }
}
