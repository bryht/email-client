use crate::{BaseDocument, node::GeneratedTextInputEvent, util::ACTION_MOD};
use blitz_traits::node_id::NodeId;
use blitz_traits::{
    SmolStr,
    events::{BlitzInputEvent, BlitzKeyEvent, DomEventData},
};
use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::local_name;

pub(super) enum KeyboardOrTextInputEvent {
    KeyPress(BlitzKeyEvent),
    AppleStandardKeyBinding(SmolStr),
}

pub(crate) fn handle_key_or_input_event(
    doc: &mut BaseDocument,
    target: NodeId,
    event: KeyboardOrTextInputEvent,
) {
    if let KeyboardOrTextInputEvent::KeyPress(event) = &event {
        if event.key == Key::Named(NamedKey::Tab) {
            let backwards = event.modifiers.contains(Modifiers::SHIFT);
            if backwards {
                doc.focus_prev_node();
            } else {
                doc.focus_next_node();
            }
            return;
        }

        // Handle copy (Ctrl+C/Cmd+C) for text selection when no text input is focused
        if event.state.is_pressed() {
            let action_mod = event.modifiers.contains(ACTION_MOD);
            if action_mod {
                if let Key::Character(c) = &event.key {
                    if c.to_lowercase() == "c" {
                        // Check if we have a text selection (and no focused text input)
                        let has_focused_text_input = doc.focus_node_id.is_some_and(|id| {
                            doc.get_node(id)
                                .and_then(|n| n.element_data())
                                .is_some_and(|e| e.text_input_data().is_some())
                        });

                        if !has_focused_text_input {
                            if let Some(text) = doc.get_selected_text() {
                                let _ = doc.shell_provider.set_clipboard_text(text);
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(node_id) = doc.focus_node_id {
        if target != node_id {
            return;
        }

        // Patch: keyboard activation. Enter on a focused button or link, and Space on a focused
        // button, checkbox or radio button, clicks it as a browser would.
        if let KeyboardOrTextInputEvent::KeyPress(key_event) = &event
            && key_event.state.is_pressed()
            && !key_event.is_auto_repeating
            && !key_event
                .modifiers
                .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
            && activates_on_key(&doc.nodes[node_id], &key_event.key)
        {
            doc.queue_ua_event(node_id, DomEventData::Click(keyboard_click(key_event)));
            return;
        }

        let node = &mut doc.nodes[node_id];
        let Some(element_data) = node.element_data_mut() else {
            return;
        };

        if let Some(input_data) = element_data.text_input_data_mut() {
            let generated_event = match event {
                KeyboardOrTextInputEvent::KeyPress(blitz_key_event) => input_data
                    .apply_keypress_event(
                        &mut doc.font_ctx.lock().unwrap(),
                        &mut doc.layout_ctx,
                        &*doc.shell_provider,
                        blitz_key_event,
                    ),
                KeyboardOrTextInputEvent::AppleStandardKeyBinding(command) => input_data
                    .apply_apple_standard_keybinding(
                        &mut doc.font_ctx.lock().unwrap(),
                        &mut doc.layout_ctx,
                        &*doc.shell_provider,
                        &command,
                    ),
            };

            if let Some(generated_event) = generated_event {
                doc.apply_generated_text_input_event(node_id, generated_event);
            }
        }
    }
}

impl BaseDocument {
    pub(crate) fn apply_generated_text_input_event(
        &mut self,
        node_id: NodeId,
        event: GeneratedTextInputEvent,
    ) {
        let node = &mut self.nodes[node_id];
        let element_data = node
            .element_data_mut()
            .expect("apply_generated_text_input_event called on a node that is not an element");
        let input_data = element_data
            .text_input_data_mut()
            .expect("apply_generated_text_input_event called on a node that is not a text input");

        match event {
            GeneratedTextInputEvent::Input => {
                // 补丁：密码框先把新输入的字符记下并换成圆点，值取真实内容。
                input_data.sync_secret(&mut self.font_ctx.lock().unwrap(), &mut self.layout_ctx);
                let value = input_data.value();
                self.queue_ua_event(node_id, DomEventData::Input(BlitzInputEvent { value }));
                self.shell_provider.request_redraw();
            }
            GeneratedTextInputEvent::Select | GeneratedTextInputEvent::PreEditChange => {
                self.shell_provider.request_redraw();
            }
            GeneratedTextInputEvent::Submit => {
                // 补丁：submit_form 会向表单发出可取消的 submit 事件。
                implicit_form_submission(self, node_id);
            }
        }
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#field-that-blocks-implicit-submission
fn implicit_form_submission(doc: &mut BaseDocument, text_target: NodeId) {
    let Some(&form_owner_id) = doc.controls_to_form.get(&text_target) else {
        return;
    };
    if doc
        .controls_to_form
        .iter()
        .filter(|(_control_id, form_id)| **form_id == form_owner_id)
        .filter_map(|(control_id, _)| doc.nodes[*control_id].element_data())
        .filter(|element_data| {
            element_data.attr(local_name!("type")).is_some_and(|t| {
                matches!(
                    t,
                    "text"
                        | "search"
                        | "email"
                        | "url"
                        | "tel"
                        | "password"
                        | "date"
                        | "month"
                        | "week"
                        | "time"
                        | "datetime-local"
                        | "number"
                )
            })
        })
        .count()
        > 1
    {
        return;
    }

    doc.submit_form(form_owner_id, form_owner_id);
}

/// Patch: whether `key` activates the focused `node` (see `handle_key_or_input_event`).
fn activates_on_key(node: &crate::Node, key: &Key) -> bool {
    let Some(element) = node.element_data() else {
        return false;
    };
    if element.attr(local_name!("disabled")).is_some() {
        return false;
    }
    let enter = *key == Key::Named(NamedKey::Enter);
    let space = matches!(key, Key::Character(c) if c == " ");
    match element.name.local.as_ref() {
        "button" | "summary" => enter || space,
        "a" => enter && element.attr(local_name!("href")).is_some(),
        "input" => match element.attr(local_name!("type")) {
            Some("button" | "submit" | "reset") => enter || space,
            Some("checkbox" | "radio") => space,
            _ => false,
        },
        _ => false,
    }
}

/// Patch: the click a keyboard activation dispatches. It has no pointer position.
fn keyboard_click(key_event: &BlitzKeyEvent) -> blitz_traits::events::BlitzPointerEvent {
    synthetic_click(key_event.modifiers)
}

/// Patch: a click with no pointer position, as dispatched by keyboard activation and by
/// assistive technology (see `BaseDocument::handle_accessibility_action`).
pub(crate) fn synthetic_click(mods: Modifiers) -> blitz_traits::events::BlitzPointerEvent {
    use blitz_traits::events::{
        BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, PointerCoords,
    };
    BlitzPointerEvent {
        id: BlitzPointerId::MOUSE,
        is_primary: true,
        coords: PointerCoords {
            page_x: 0.0,
            page_y: 0.0,
            screen_x: 0.0,
            screen_y: 0.0,
            client_x: 0.0,
            client_y: 0.0,
        },
        button: MouseEventButton::Main,
        buttons: MouseEventButtons::empty(),
        mods,
        details: Default::default(),
        element: Default::default(),
        active_pointers: Default::default(),
    }
}
