//! Small builders shared by the parts of the window.

use std::path::PathBuf;

use windows_reactor::*;

use super::theme::{CONTROL_HEIGHT_MD, Palette, RADIUS_SM, SPACE_SM, SPACE_XL, SPACE_XS, brush};
use super::view::Context;
use super::{Message, icons};

/// Fits an icon between the paddings of a button.
const ICON_BUTTON: f64 = 40.0;

pub(super) fn button(
    context: &Context,
    label: &str,
    enabled: bool,
    message: impl Fn() -> Message + 'static,
) -> View {
    Button::new()
        .is_enabled(enabled)
        .on_click(context.callback(move |()| message()))
        .content(label)
}

/// A borderless button.
pub(super) fn ghost(palette: &Palette) -> Button {
    Button::new()
        .style(ButtonStyle::Subtle)
        .min_width(0.0)
        .resource_overrides(
            ResourceOverrides::new()
                .set("SubtleButtonBackgroundPointerOver", palette.hover)
                .set("SubtleButtonBackgroundPressed", palette.active)
                .set("SubtleButtonBackgroundDisabled", Color::transparent()),
        )
}

/// A surface behind a button that stands out while it is chosen. The resources of
/// a button do not follow later changes, so the button cannot colour itself.
pub(super) fn chosen(active: bool, color: Color, button: impl Into<View>) -> View {
    Border::new()
        .corner_radius(CornerRadius::uniform(RADIUS_SM))
        .background(brush(if active { color } else { Color::transparent() }))
        .content(button)
}

/// A surface behind a button that marks it as the chosen one: filled, with a
/// pill of the accent at its left.
pub(super) fn selected(
    active: bool,
    fill: Color,
    accent: Color,
    pill_height: f64,
    button: impl Into<View>,
) -> View {
    let shown = |color| if active { color } else { Color::transparent() };
    Border::new()
        .corner_radius(CornerRadius::uniform(RADIUS_SM))
        .background(brush(shown(fill)))
        .content(Grid::new().children((
            Border::new().content(button),
            accent_mark(pill_height, shown(accent)).horizontal_alignment(HorizontalAlignment::Left),
        )))
}

/// What stands where there is nothing to show: an icon, a title and a hint.
pub(super) fn empty_state(palette: &Palette, icon: icons::Icon, title: &str, hint: &str) -> View {
    let card = surface(32.0, brush(palette.card), brush(palette.subtle_border))
        .width(64.0)
        .height(64.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .content(
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .content(icons::show(icon, palette.text_tertiary, 28.0)),
        );
    StackPanel::new()
        .spacing(SPACE_SM)
        .margin(Thickness::uniform(SPACE_XL))
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            card,
            heading()
                .font_size(14.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .text(title.to_string()),
            caption(palette.muted)
                .max_width(320.0)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .horizontal_alignment(HorizontalAlignment::Center)
                .text(hint.to_string()),
        ))
}

/// A square borderless button that holds an icon.
pub(super) fn icon_button(palette: &Palette) -> Button {
    ghost(palette).width(ICON_BUTTON).height(CONTROL_HEIGHT_MD)
}

/// A borderless button as wide as its list, with its content at the left.
pub(super) fn list_button(palette: &Palette, height: f64) -> Button {
    ghost(palette)
        .height(height)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Left)
}

/// An icon, dimmed while its button cannot be pressed.
fn dimmed(icon: icons::Icon, palette: &Palette, enabled: bool) -> View {
    let color = if enabled {
        palette.foreground
    } else {
        palette.text_tertiary
    };
    icons::show(icon, color, 16.0)
}

/// A square toolbar button: an icon, with its name in a tooltip.
pub(super) fn tool(
    context: &Context,
    palette: &Palette,
    icon: icons::Icon,
    name: &str,
    enabled: bool,
    message: impl Fn() -> Message + 'static,
) -> View {
    icon_button(palette)
        .is_enabled(enabled)
        .on_click(context.callback(move |()| message()))
        .automation_name(name)
        .content(dimmed(icon, palette, enabled))
        .tooltip(name)
}

pub(super) fn row(spacing: f64, children: impl IntoViews) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(spacing)
        .children(children)
}

pub(super) fn label(text: impl Into<String>) -> View {
    TextBlock::new()
        .vertical_alignment(VerticalAlignment::Center)
        .text(text.into())
        .into()
}

/// Places any view in a row of a grid.
pub(super) fn at(row: i32, child: impl Into<View>) -> View {
    Border::new().grid_row(row).content(child)
}

/// Places any view in a column of a grid.
pub(super) fn beside(column: i32, child: impl Into<View>) -> View {
    Border::new()
        .grid_column(column)
        .vertical_alignment(VerticalAlignment::Center)
        .content(child)
}

/// Places a view that fills a column of a grid.
pub(super) fn column(column: i32, child: impl Into<View>) -> View {
    Border::new().grid_column(column).content(child)
}

/// A surface of one colour, to be sized into a line.
pub(super) fn rule(color: Color) -> Border {
    Border::new().background(brush(color))
}

/// A thin vertical line between groups of buttons.
pub(super) fn divider(palette: &Palette) -> View {
    rule(palette.subtle_border)
        .width(1.0)
        .height(20.0)
        .margin(Thickness::xy(SPACE_XS, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}

/// A border with lines on the sides given by `thickness`.
pub(super) fn edged(color: Color, thickness: Thickness) -> Border {
    Border::new()
        .border_brush(brush(color))
        .border_thickness(thickness)
}

/// A rounded surface with a line of one pixel around it.
pub(super) fn surface(radius: f64, background: Brush, edge: Brush) -> Border {
    Border::new()
        .corner_radius(CornerRadius::uniform(radius))
        .background(background)
        .border_brush(edge)
        .border_thickness(Thickness::uniform(1.0))
}

/// A strip across the window with a line below it.
pub(super) fn strip(palette: &Palette, height: f64, child: impl Into<View>) -> View {
    edged(palette.subtle_border, Thickness::new(0.0, 0.0, 0.0, 1.0))
        .height(height)
        .padding(Thickness::xy(SPACE_SM, 0.0))
        .background(brush(palette.bar))
        .content(child)
}

/// A text kept to one line, cut with an ellipsis.
pub(super) fn ellipsis() -> TextBlock {
    TextBlock::new()
        .max_lines(1)
        .text_trimming(TextTrimming::CharacterEllipsis)
}

/// A smaller text in the given colour.
pub(super) fn caption(color: Color) -> TextBlock {
    TextBlock::new().font_size(12.0).foreground(brush(color))
}

/// A text that titles what is below it.
pub(super) fn heading() -> TextBlock {
    TextBlock::new().font_weight(FontWeight::SEMI_BOLD)
}

/// A text field that reports what is typed.
pub(super) fn input(
    context: &Context,
    text: &str,
    placeholder: &str,
    message: impl Fn(String) -> Message + 'static,
) -> TextBox {
    TextBox::new()
        .text(text.to_string())
        .placeholder_text(placeholder.to_string())
        .on_text_changed(context.callback(message))
}

/// The small bar that marks the chosen row.
pub(super) fn accent_mark(height: f64, color: Color) -> Border {
    rule(color)
        .width(3.0)
        .height(height)
        .corner_radius(CornerRadius::uniform(1.5))
        .vertical_alignment(VerticalAlignment::Center)
}

/// How full something is, in a bar `width` wide. `frame` places the bar.
pub(super) fn usage_bar(
    frame: Border,
    width: f64,
    height: f64,
    used: f64,
    palette: &Palette,
) -> View {
    let radius = CornerRadius::uniform(height / 2.0);
    frame
        .height(height)
        .corner_radius(radius.clone())
        .background(brush(palette.input))
        .content(
            Border::new()
                .width(width * used.clamp(0.0, 1.0))
                .horizontal_alignment(HorizontalAlignment::Left)
                .corner_radius(radius)
                .background(brush(palette.usage_color(used))),
        )
}

/// An item of a tile or column view: highlighted while selected, and pressed
/// like a row of the list.
pub(super) fn selectable_row(
    context: &Context,
    palette: &Palette,
    selected: bool,
    path: PathBuf,
    width: f64,
    height: f64,
) -> Border {
    let sender = context.sender();
    Border::new()
        .width(width)
        .height(height)
        .padding(Thickness::xy(6.0, SPACE_XS))
        .corner_radius(CornerRadius::uniform(RADIUS_SM))
        .background(brush(if selected {
            palette.active
        } else {
            Color::transparent()
        }))
        .on_pointer_pressed(move |pointer: PointerEventInfo| {
            sender.send(Message::Pressed(path.clone(), pointer));
        })
}
