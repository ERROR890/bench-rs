//! Screen reader and keyboard support. iced publishes no accessibility tree, so each
//! control is wrapped in [`Accessible`], and the tree sent to AccessKit is read back
//! from the widgets that are really on screen.

pub(crate) mod controls;

use accesskit::{Action, Node, NodeId, Role, Toggled, Tree, TreeId, TreeUpdate};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{operation, tree, Operation, Widget};
use iced::advanced::{overlay, renderer, Clipboard, Renderer as _, Shell};
use iced::keyboard::key::Named;
use iced::{keyboard, mouse, Element, Event, Length, Rectangle, Size, Vector};
use std::any::Any;
use std::sync::{Mutex, MutexGuard};

/// What a control is, and how the keyboard drives it beyond a plain press.
pub(crate) enum Kind<M> {
    Button,
    Toggle(bool),
    /// A drop-down list. Arrows choose the neighbouring option.
    Choice {
        value: String,
        previous: Option<M>,
        next: Option<M>,
    },
    Range {
        value: f64,
        lower: Option<M>,
        higher: Option<M>,
    },
    /// A text field or editor. The widget inside takes keyboard focus itself.
    Field,
    Image,
}

impl<M> Kind<M> {
    fn role(&self) -> Role {
        match self {
            Kind::Button => Role::Button,
            Kind::Toggle(_) => Role::Switch,
            Kind::Choice { .. } => Role::ComboBox,
            Kind::Range { .. } => Role::Slider,
            Kind::Field => Role::TextInput,
            Kind::Image => Role::Image,
        }
    }

    fn takes_focus(&self) -> bool {
        !matches!(self, Kind::Field | Kind::Image)
    }
}

pub(crate) struct Accessible<'a, M> {
    content: Element<'a, M>,
    kind: Kind<M>,
    label: Option<String>,
    enabled: bool,
}

impl<'a, M> Accessible<'a, M> {
    pub(crate) fn new(
        content: impl Into<Element<'a, M>>,
        kind: Kind<M>,
        label: Option<String>,
        enabled: bool,
    ) -> Self {
        Self {
            content: content.into(),
            kind,
            label,
            enabled,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    focused: bool,
    /// Set by a screen reader; performed on the next event the widget sees.
    press: bool,
    /// Increase or decrease, likewise.
    step: Option<bool>,
}

impl operation::Focusable for State {
    fn is_focused(&self) -> bool {
        self.focused
    }
    fn focus(&mut self) {
        self.focused = true;
    }
    fn unfocus(&mut self) {
        self.focused = false;
    }
}

/// Handed to operations when they enter a control.
struct Enter {
    role: Role,
    label: Option<String>,
    enabled: bool,
    toggled: Option<bool>,
    value: Option<String>,
    number: Option<f64>,
    focused: bool,
    press: bool,
    step: Option<bool>,
}

/// Handed to operations when they leave a control.
struct Leave;

impl<M: Clone> Widget<M, iced::Theme, iced::Renderer> for Accessible<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<tree::Tree> {
        vec![tree::Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut tree::Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut tree::Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut tree::Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<State>();
        let mut enter = Enter {
            role: self.kind.role(),
            label: self.label.clone(),
            enabled: self.enabled,
            toggled: match self.kind {
                Kind::Toggle(on) => Some(on),
                _ => None,
            },
            value: match &self.kind {
                Kind::Choice { value, .. } => Some(value.clone()),
                _ => None,
            },
            number: match self.kind {
                Kind::Range { value, .. } => Some(value),
                _ => None,
            },
            focused: state.focused,
            press: false,
            step: None,
        };
        operation.custom(None, bounds, &mut enter);
        state.press |= enter.press && self.enabled;
        if self.enabled && enter.step.is_some() {
            state.step = enter.step;
        }
        if self.enabled && self.kind.takes_focus() {
            operation.focusable(None, bounds, state);
        }
        let content = &mut self.content;
        let child = &mut tree.children[0];
        operation.traverse(&mut |operation| {
            content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        });
        operation.custom(None, bounds, &mut Leave);
    }

    fn update(
        &mut self,
        tree: &mut tree::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        // The pointer takes over from the keyboard.
        if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) {
            state.focused = false;
        }
        let mut press = std::mem::take(&mut state.press);
        // A list opened by a screen reader could not be read, so a press moves on one.
        let mut step = std::mem::take(&mut state.step);
        if press && matches!(self.kind, Kind::Choice { .. }) {
            press = false;
            step = Some(true);
        }
        if let Some(higher) = step {
            let message = match &self.kind {
                Kind::Choice { previous, next, .. } => if higher { next } else { previous },
                Kind::Range {
                    lower, higher: up, ..
                } => {
                    if higher {
                        up
                    } else {
                        lower
                    }
                }
                _ => &None,
            };
            if let Some(message) = message {
                shell.publish(message.clone());
            }
        }
        if state.focused && self.enabled {
            if let Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(key),
                modifiers,
                ..
            }) = event
            {
                if !modifiers.control() && !modifiers.alt() {
                    let message = match (&self.kind, key) {
                        (Kind::Choice { previous, .. }, Named::ArrowUp | Named::ArrowLeft) => {
                            previous.clone()
                        }
                        (
                            Kind::Choice { next, .. },
                            Named::ArrowDown | Named::ArrowRight | Named::Enter | Named::Space,
                        ) => next.clone(),
                        (Kind::Range { lower, .. }, Named::ArrowDown | Named::ArrowLeft) => {
                            lower.clone()
                        }
                        (Kind::Range { higher, .. }, Named::ArrowUp | Named::ArrowRight) => {
                            higher.clone()
                        }
                        (Kind::Button | Kind::Toggle(_), Named::Enter | Named::Space) => {
                            press = true;
                            None
                        }
                        _ => None,
                    };
                    if let Some(message) = message {
                        shell.publish(message);
                        shell.capture_event();
                        return;
                    }
                }
            }
        }
        let child = &mut tree.children[0];
        if press {
            // Press through the real widget, so it behaves as it does for a click.
            let at = mouse::Cursor::Available(layout.bounds().center());
            for click in [
                mouse::Event::ButtonPressed(mouse::Button::Left),
                mouse::Event::ButtonReleased(mouse::Button::Left),
            ] {
                let mut messages = Vec::new();
                let mut inner = Shell::new(&mut messages);
                self.content.as_widget_mut().update(
                    child,
                    &Event::Mouse(click),
                    layout,
                    at,
                    renderer,
                    clipboard,
                    &mut inner,
                    viewport,
                );
                shell.merge(inner, |message| message);
            }
        }
        self.content.as_widget_mut().update(
            child, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn draw(
        &self,
        tree: &tree::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        if tree.state.downcast_ref::<State>().focused {
            renderer.with_layer(*viewport, |renderer| {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: layout.bounds().expand(2.0),
                        border: iced::Border {
                            color: style.text_color,
                            width: 2.0,
                            radius: 8.0.into(),
                        },
                        ..renderer::Quad::default()
                    },
                    iced::Color::TRANSPARENT,
                );
            });
        }
    }

    fn mouse_interaction(
        &self,
        tree: &tree::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut tree::Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, M: Clone + 'a> From<Accessible<'a, M>> for Element<'a, M> {
    fn from(widget: Accessible<'a, M>) -> Self {
        Element::new(widget)
    }
}

/// One thing a screen reader can read or act on.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub role: Role,
    pub label: String,
    pub value: Option<String>,
    pub number: Option<f64>,
    pub toggled: Option<bool>,
    pub enabled: bool,
    pub focused: bool,
    pub bounds: Rectangle,
    /// Position among the wrapped controls, used to act on it again.
    pub control: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    pub entries: Vec<Entry>,
    /// How far the page has to scroll to bring the focused control into view.
    pub scroll_by: Option<f32>,
}

#[derive(Default)]
struct Collect {
    snapshot: Snapshot,
    open: Vec<usize>,
    controls: usize,
    /// Visible area and scroll offset of the page, once it has been passed.
    page: Option<(Rectangle, f32)>,
}

fn push_text(label: &mut String, text: &str) {
    if !text.trim().is_empty() {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(text.trim());
    }
}

impl Operation<Snapshot> for Collect {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Snapshot>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&iced::advanced::widget::Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn operation::Scrollable,
    ) {
        if id == Some(&iced::advanced::widget::Id::new("page-scroll")) {
            self.page = Some((bounds, translation.y));
        }
    }

    fn custom(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn Any,
    ) {
        if let Some(enter) = state.downcast_ref::<Enter>() {
            self.open.push(self.snapshot.entries.len());
            self.snapshot.entries.push(Entry {
                role: enter.role,
                label: enter.label.clone().unwrap_or_default(),
                value: enter.value.clone(),
                number: enter.number,
                toggled: enter.toggled,
                enabled: enter.enabled,
                focused: enter.focused,
                bounds,
                control: Some(self.controls),
            });
            self.controls += 1;
        } else if state.is::<Leave>() {
            self.open.pop();
        }
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn operation::Focusable,
    ) {
        if let Some(&index) = self.open.last() {
            self.snapshot.entries[index].focused |= state.is_focused();
        }
    }

    fn text_input(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn operation::TextInput,
    ) {
        if let Some(&index) = self.open.last() {
            self.snapshot.entries[index].value = Some(state.text().to_string());
        }
    }

    fn text(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        bounds: Rectangle,
        text: &str,
    ) {
        if let Some(&index) = self.open.last() {
            // A control named by its caller keeps that name.
            let entry = &mut self.snapshot.entries[index];
            if matches!(entry.role, Role::Button | Role::Switch) {
                push_text(&mut entry.label, text);
            }
        } else if !text.trim().is_empty() {
            self.snapshot.entries.push(Entry {
                role: Role::Label,
                label: text.trim().to_string(),
                value: None,
                number: None,
                toggled: None,
                enabled: true,
                focused: false,
                bounds,
                control: None,
            });
        }
    }

    fn finish(&self) -> operation::Outcome<Snapshot> {
        let mut snapshot = self.snapshot.clone();
        if let (Some((view, offset)), Some(focused)) =
            (self.page, snapshot.entries.iter().find(|e| e.focused))
        {
            // Bounds inside the page are in content coordinates.
            if focused.bounds.x >= view.x {
                let top = focused.bounds.y - offset;
                let bottom = top + focused.bounds.height;
                if bottom > view.y + view.height {
                    snapshot.scroll_by = Some(bottom - view.y - view.height + 12.0);
                } else if top < view.y {
                    snapshot.scroll_by = Some(top - view.y - 12.0);
                }
            }
        }
        operation::Outcome::Some(snapshot)
    }
}

/// Reads the controls and text now on screen.
pub(crate) fn snapshot() -> iced::Task<Snapshot> {
    iced::advanced::widget::operate(Collect::default())
}

/// Focuses or presses one control, as a screen reader asked.
struct Act {
    target: usize,
    press: bool,
    step: Option<bool>,
    next: usize,
    current: Option<usize>,
}

impl<T> Operation<T> for Act {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn custom(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn Any,
    ) {
        if let Some(enter) = state.downcast_mut::<Enter>() {
            self.current = Some(self.next);
            enter.press = self.press && self.next == self.target;
            enter.step = self.step.filter(|_| self.next == self.target);
            self.next += 1;
        } else if state.is::<Leave>() {
            self.current = None;
        }
    }

    fn focusable(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: Rectangle,
        state: &mut dyn operation::Focusable,
    ) {
        if self.current == Some(self.target) {
            state.focus();
        } else {
            state.unfocus();
        }
    }
}

pub(crate) fn act<T: Send + 'static>(control: usize, action: Action) -> iced::Task<T> {
    iced::advanced::widget::operate(Act {
        target: control,
        press: action == Action::Click,
        step: match action {
            Action::Increment => Some(true),
            Action::Decrement => Some(false),
            _ => None,
        },
        next: 0,
        current: None,
    })
}

const ROOT: NodeId = NodeId(0);

fn node_id(entry: &Entry, seen: &mut std::collections::HashMap<u64, u64>) -> NodeId {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (entry.role as u8, &entry.label).hash(&mut hasher);
    let key = hasher.finish();
    let count = seen.entry(key).or_insert(0);
    *count += 1;
    // Stable across refreshes, so a screen reader keeps its place.
    NodeId(key.wrapping_add(*count).max(1))
}

/// The AccessKit tree for a snapshot, and which control each node drives.
pub(crate) fn tree_update(
    snapshot: &Snapshot,
    status: &str,
    scale: f64,
) -> (TreeUpdate, std::collections::HashMap<NodeId, usize>) {
    let mut seen = Default::default();
    let mut nodes = Vec::new();
    let mut children = Vec::new();
    let mut controls = std::collections::HashMap::new();
    let mut focus = ROOT;
    for entry in &snapshot.entries {
        let id = node_id(entry, &mut seen);
        let mut node = Node::new(entry.role);
        if entry.role == Role::Label {
            node.set_value(entry.label.clone());
        } else {
            node.set_label(if entry.label.is_empty() {
                "Unnamed control".to_string()
            } else {
                entry.label.clone()
            });
        }
        if let Some(value) = &entry.value {
            node.set_value(value.clone());
            // Without text runs, only the description is read out for a field.
            node.set_description(value.clone());
            if entry.role == Role::ComboBox {
                node.add_action(Action::Increment);
                node.add_action(Action::Decrement);
            }
        }
        if let Some(number) = entry.number {
            node.set_numeric_value(number);
            node.add_action(Action::Increment);
            node.add_action(Action::Decrement);
        }
        if let Some(on) = entry.toggled {
            node.set_toggled(if on { Toggled::True } else { Toggled::False });
        }
        if !entry.enabled {
            node.set_disabled();
        } else if let Some(control) = entry.control {
            controls.insert(id, control);
            node.add_action(Action::Focus);
            if matches!(entry.role, Role::Button | Role::Switch | Role::ComboBox) {
                node.add_action(Action::Click);
            }
        }
        let b = entry.bounds;
        node.set_bounds(accesskit::Rect {
            x0: f64::from(b.x) * scale,
            y0: f64::from(b.y) * scale,
            x1: f64::from(b.x + b.width) * scale,
            y1: f64::from(b.y + b.height) * scale,
        });
        if entry.focused {
            focus = id;
        }
        children.push(id);
        nodes.push((id, node));
    }
    let status_id = NodeId(u64::MAX);
    let mut live = Node::new(Role::Status);
    live.set_label(status.to_string());
    live.set_value(status.to_string());
    live.set_live(accesskit::Live::Polite);
    children.push(status_id);
    nodes.push((status_id, live));
    let mut root = Node::new(Role::Window);
    root.set_label("Dora Bench");
    root.set_children(children);
    nodes.push((ROOT, root));
    (
        TreeUpdate {
            nodes,
            tree: Some(Tree::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus,
        },
        controls,
    )
}

#[derive(Default)]
struct Shared {
    latest: Option<TreeUpdate>,
    requests: Vec<(NodeId, Action)>,
    active: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    latest: None,
    requests: Vec::new(),
    active: false,
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Whether a screen reader is listening.
pub(crate) fn active() -> bool {
    shared().active
}

pub(crate) fn take_requests() -> Vec<(NodeId, Action)> {
    std::mem::take(&mut shared().requests)
}

struct Handler;

impl accesskit::ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let mut shared = shared();
        shared.active = true;
        shared.latest.clone()
    }
}

impl accesskit::ActionHandler for Handler {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        shared()
            .requests
            .push((request.target_node, request.action));
    }
}

impl accesskit::DeactivationHandler for Handler {
    fn deactivate_accessibility(&mut self) {
        shared().active = false;
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;

    static ADAPTER: Mutex<Option<accesskit_unix::Adapter>> = Mutex::new(None);

    pub(crate) fn install() {
        if let Ok(mut adapter) = ADAPTER.lock() {
            adapter.get_or_insert_with(|| accesskit_unix::Adapter::new(Handler, Handler, Handler));
        }
    }

    pub(super) fn publish(update: TreeUpdate) {
        if let Ok(mut adapter) = ADAPTER.lock() {
            if let Some(adapter) = adapter.as_mut() {
                adapter.update_if_active(|| update);
            }
        }
    }

    pub(crate) fn window_focus(focused: bool) {
        if let Ok(mut adapter) = ADAPTER.lock() {
            if let Some(adapter) = adapter.as_mut() {
                adapter.update_window_focus_state(focused);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::cell::RefCell;

    // The adapter belongs to the thread that owns the window.
    thread_local! {
        static ADAPTER: RefCell<Option<accesskit_windows::SubclassingAdapter>> =
            const { RefCell::new(None) };
    }

    /// Must run on the window's thread, before the window is first shown.
    pub(crate) fn install(window: &dyn iced::window::Window) {
        use raw_window_handle::RawWindowHandle;
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let hwnd = accesskit_windows::HWND(handle.hwnd.get() as *mut std::ffi::c_void);
        let adapter = accesskit_windows::SubclassingAdapter::new(hwnd, Handler, Handler);
        ADAPTER.with(|slot| *slot.borrow_mut() = Some(adapter));
    }

    pub(super) fn publish(update: TreeUpdate) {
        let events = ADAPTER.with(|slot| {
            slot.borrow_mut()
                .as_mut()
                .and_then(|adapter| adapter.update_if_active(|| update))
        });
        if let Some(events) = events {
            events.raise();
        }
    }

    // Window subclassing reports focus by itself.
    pub(crate) fn window_focus(_focused: bool) {}
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub(crate) fn install() {}
    pub(super) fn publish(_update: accesskit::TreeUpdate) {}
    pub(crate) fn window_focus(_focused: bool) {}
}

pub(crate) use platform::{install, window_focus};

pub(crate) fn publish(update: TreeUpdate) {
    shared().latest = Some(update.clone());
    platform::publish(update);
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::Point;

    fn entry(role: Role, label: &str, control: Option<usize>, focused: bool) -> Entry {
        Entry {
            role,
            label: label.into(),
            value: None,
            number: None,
            toggled: None,
            enabled: true,
            focused,
            bounds: Rectangle::new(Point::ORIGIN, Size::new(10.0, 10.0)),
            control,
        }
    }

    #[test]
    fn tree_names_controls_and_follows_focus() {
        let snapshot = Snapshot {
            entries: vec![
                entry(Role::Label, "Benchmarks", None, false),
                entry(Role::Button, "Refresh", Some(0), false),
                entry(Role::Button, "Refresh", Some(1), true),
            ],
            scroll_by: None,
        };
        let (update, controls) = tree_update(&snapshot, "Ready", 1.0);
        assert_eq!(controls.len(), 2, "twins keep separate ids");
        assert_eq!(controls[&update.focus], 1);
        let again = tree_update(&snapshot, "Saved", 1.0).0;
        assert_eq!(again.focus, update.focus, "ids are stable across refreshes");
    }
}
