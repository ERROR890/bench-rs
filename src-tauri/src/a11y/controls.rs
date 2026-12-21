//! iced's controls, wrapped so the keyboard and screen readers can use them. The builder
//! methods mirror iced's, so screens read as before; [`named`](Pick::named) supplies a
//! name where a control has no text of its own.

use super::{Accessible, Kind};
use iced::widget::{self, overlay::menu, pick_list, text_input};
use iced::{Element, Length, Padding, Pixels};
use std::borrow::Borrow;
use std::rc::Rc;

pub(crate) struct Button<'a, M> {
    inner: widget::Button<'a, M>,
    enabled: bool,
    name: Option<String>,
}

pub(crate) fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>) -> Button<'a, M> {
    Button {
        inner: widget::button(content),
        enabled: false,
        name: None,
    }
}

impl<'a, M: Clone + 'a> Button<'a, M> {
    pub(crate) fn on_press(mut self, message: M) -> Self {
        self.inner = self.inner.on_press(message);
        self.enabled = true;
        self
    }
    pub(crate) fn on_press_maybe(mut self, message: Option<M>) -> Self {
        self.enabled = message.is_some();
        self.inner = self.inner.on_press_maybe(message);
        self
    }
    pub(crate) fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }
    pub(crate) fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }
    pub(crate) fn height(mut self, height: impl Into<Length>) -> Self {
        self.inner = self.inner.height(height);
        self
    }
    pub(crate) fn style(
        mut self,
        style: impl Fn(&iced::Theme, widget::button::Status) -> widget::button::Style + 'a,
    ) -> Self {
        self.inner = self.inner.style(style);
        self
    }
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

impl<'a, M: Clone + 'a> From<Button<'a, M>> for Element<'a, M> {
    fn from(button: Button<'a, M>) -> Self {
        Accessible::new(button.inner, Kind::Button, button.name, button.enabled).into()
    }
}

type PickInner<'a, T, L, V, M> = widget::PickList<'a, T, L, V, M>;

pub(crate) struct Pick<'a, T, L, V, M>
where
    T: ToString + PartialEq + Clone,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    M: Clone + 'a,
{
    inner: PickInner<'a, T, L, V, M>,
    value: String,
    previous: Option<M>,
    next: Option<M>,
    name: String,
}

pub(crate) fn pick<'a, T, L, V, M>(
    options: L,
    selected: Option<V>,
    on_selected: impl Fn(T) -> M + 'a,
) -> Pick<'a, T, L, V, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    M: Clone + 'a,
{
    let on_selected = Rc::new(on_selected);
    let list: &[T] = options.borrow();
    let at = selected
        .as_ref()
        .and_then(|value| list.iter().position(|option| option == value.borrow()));
    let value = selected
        .as_ref()
        .map(|value| value.borrow().to_string())
        .unwrap_or_default();
    // The arrows wrap around, so every option is reachable in either direction.
    let count = list.len();
    let neighbour = |step: usize| {
        (count > 0).then(|| {
            let index = at.map_or(0, |at| (at + step) % count);
            on_selected(list[index].clone())
        })
    };
    let previous = neighbour(count.saturating_sub(1));
    let next = neighbour(1);
    let choose = on_selected.clone();
    Pick {
        inner: widget::pick_list(options, selected, move |option| choose(option)),
        value,
        previous,
        next,
        name: "Selection".into(),
    }
}

impl<'a, T, L, V, M> Pick<'a, T, L, V, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    M: Clone + 'a,
{
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    pub(crate) fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }
    pub(crate) fn text_size(mut self, size: impl Into<Pixels>) -> Self {
        self.inner = self.inner.text_size(size);
        self
    }
    pub(crate) fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }
    pub(crate) fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.inner = self.inner.placeholder(placeholder);
        self
    }
    pub(crate) fn style(
        mut self,
        style: impl Fn(&iced::Theme, pick_list::Status) -> pick_list::Style + 'a,
    ) -> Self {
        self.inner = self.inner.style(style);
        self
    }
    pub(crate) fn menu_style(mut self, style: impl Fn(&iced::Theme) -> menu::Style + 'a) -> Self {
        self.inner = self.inner.menu_style(style);
        self
    }
}

impl<'a, T, L, V, M> From<Pick<'a, T, L, V, M>> for Element<'a, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    M: Clone + 'a,
{
    fn from(pick: Pick<'a, T, L, V, M>) -> Self {
        Accessible::new(
            pick.inner,
            Kind::Choice {
                value: pick.value,
                previous: pick.previous,
                next: pick.next,
            },
            Some(pick.name),
            true,
        )
        .into()
    }
}

pub(crate) struct Toggle<'a, M> {
    inner: widget::Toggler<'a, M>,
    on: bool,
    enabled: bool,
    name: String,
}

pub(crate) fn toggle<'a, M: Clone + 'a>(on: bool) -> Toggle<'a, M> {
    Toggle {
        inner: widget::toggler(on),
        on,
        enabled: false,
        name: "Switch".into(),
    }
}

impl<'a, M: Clone + 'a> Toggle<'a, M> {
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    pub(crate) fn on_toggle(mut self, message: impl Fn(bool) -> M + 'a) -> Self {
        self.inner = self.inner.on_toggle(message);
        self.enabled = true;
        self
    }
    pub(crate) fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.inner = self.inner.size(size);
        self
    }
    pub(crate) fn style(
        mut self,
        style: impl Fn(&iced::Theme, widget::toggler::Status) -> widget::toggler::Style + 'a,
    ) -> Self {
        self.inner = self.inner.style(style);
        self
    }
}

impl<'a, M: Clone + 'a> From<Toggle<'a, M>> for Element<'a, M> {
    fn from(toggle: Toggle<'a, M>) -> Self {
        Accessible::new(
            toggle.inner,
            Kind::Toggle(toggle.on),
            Some(toggle.name),
            toggle.enabled,
        )
        .into()
    }
}

pub(crate) struct Check<'a, M> {
    inner: widget::Checkbox<'a, M>,
    on: bool,
    enabled: bool,
    name: String,
}

pub(crate) fn check<'a, M: Clone + 'a>(on: bool) -> Check<'a, M> {
    Check {
        inner: widget::checkbox(on),
        on,
        enabled: false,
        name: "Checkbox".into(),
    }
}

impl<'a, M: Clone + 'a> Check<'a, M> {
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    pub(crate) fn on_toggle(mut self, message: impl Fn(bool) -> M + 'a) -> Self {
        self.inner = self.inner.on_toggle(message);
        self.enabled = true;
        self
    }
}

impl<'a, M: Clone + 'a> From<Check<'a, M>> for Element<'a, M> {
    fn from(check: Check<'a, M>) -> Self {
        Accessible::new(
            check.inner,
            Kind::Toggle(check.on),
            Some(check.name),
            check.enabled,
        )
        .into()
    }
}

pub(crate) struct Slide<'a, M> {
    inner: widget::Slider<'a, f32, M>,
    range: (f32, f32),
    value: f32,
    step: f32,
    message: Rc<dyn Fn(f32) -> M + 'a>,
    name: String,
}

pub(crate) fn slide<'a, M: Clone + 'a>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_change: impl Fn(f32) -> M + 'a,
) -> Slide<'a, M> {
    let message: Rc<dyn Fn(f32) -> M + 'a> = Rc::new(on_change);
    let change = message.clone();
    let ends = (*range.start(), *range.end());
    Slide {
        inner: widget::slider(range, value, move |value| change(value)),
        range: ends,
        value,
        step: 1.0,
        message,
        name: "Level".into(),
    }
}

impl<'a, M: Clone + 'a> Slide<'a, M> {
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    pub(crate) fn step(mut self, step: f32) -> Self {
        self.step = step;
        self.inner = self.inner.step(step);
        self
    }
    pub(crate) fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }
}

impl<'a, M: Clone + 'a> From<Slide<'a, M>> for Element<'a, M> {
    fn from(slide: Slide<'a, M>) -> Self {
        let (low, high) = slide.range;
        let lower = (slide.message)((slide.value - slide.step).max(low));
        let higher = (slide.message)((slide.value + slide.step).min(high));
        Accessible::new(
            slide.inner,
            Kind::Range {
                value: f64::from(slide.value),
                lower: Some(lower),
                higher: Some(higher),
            },
            Some(slide.name),
            true,
        )
        .into()
    }
}

pub(crate) struct Field<'a, M: Clone> {
    inner: widget::TextInput<'a, M>,
    name: String,
}

pub(crate) fn field<'a, M: Clone + 'a>(placeholder: &str, value: &str) -> Field<'a, M> {
    Field {
        inner: widget::text_input(placeholder, value),
        name: placeholder.to_string(),
    }
}

impl<'a, M: Clone + 'a> Field<'a, M> {
    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    pub(crate) fn id(mut self, id: impl Into<widget::Id>) -> Self {
        self.inner = self.inner.id(id);
        self
    }
    pub(crate) fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.inner = self.inner.size(size);
        self
    }
    pub(crate) fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }
    pub(crate) fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }
    pub(crate) fn on_input(mut self, message: impl Fn(String) -> M + 'a) -> Self {
        self.inner = self.inner.on_input(message);
        self
    }
    pub(crate) fn on_submit(mut self, message: M) -> Self {
        self.inner = self.inner.on_submit(message);
        self
    }
    pub(crate) fn style(
        mut self,
        style: impl Fn(&iced::Theme, text_input::Status) -> text_input::Style + 'a,
    ) -> Self {
        self.inner = self.inner.style(style);
        self
    }
}

impl<'a, M: Clone + 'a> From<Field<'a, M>> for Element<'a, M> {
    fn from(field: Field<'a, M>) -> Self {
        Accessible::new(field.inner, Kind::Field, Some(field.name), true).into()
    }
}
