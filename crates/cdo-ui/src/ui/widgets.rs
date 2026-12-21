use egui::style::ScrollStyle;
use egui::{Color32, FontId, Layout, Margin, Rect, RichText, Stroke, StrokeKind, pos2};

use eframe::egui;

use super::*;

pub(super) fn shared_style(style: &mut egui::Style) {
    style.spacing.item_spacing = vec2(6.0, 4.0);
    style.spacing.button_padding = vec2(8.0, 4.0);
    style.spacing.interact_size.y = 22.0;
    style.animation_time = 0.12;
    // Only text edit fields should be selectable.
    style.interaction.selectable_labels = false;
    style.interaction.multi_widget_text_select = false;
    style.spacing.scroll = compact_scroll_style();
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(12.0));
}

/// Narrow, non-expanding scroll bars. The width stays the same on hover,
/// and the reserved gutter is handled by the scroll content itself.
pub(super) fn compact_scroll_style() -> ScrollStyle {
    let mut scroll = ScrollStyle::floating();
    scroll.bar_width = SCROLL_BAR_WIDTH;
    scroll.floating_width = SCROLL_BAR_WIDTH;
    scroll.floating_allocated_width = 0.0;
    scroll.foreground_color = false;
    scroll.dormant_background_opacity = 1.0;
    scroll.active_background_opacity = 1.0;
    scroll.interact_background_opacity = 1.0;
    scroll.dormant_handle_opacity = 1.0;
    scroll.active_handle_opacity = 1.0;
    scroll.interact_handle_opacity = 1.0;
    scroll.content_margin = Margin::ZERO;
    scroll.fade.strength = 0.0;
    scroll
}

pub(super) fn full_width_separator(ui: &mut egui::Ui) {
    let y = ui.cursor().top();
    let color = if ui.visuals().dark_mode {
        Color32::from_gray(78)
    } else {
        Color32::from_gray(180)
    };
    ui.painter().hline(
        ui.ctx().content_rect().x_range(),
        y,
        Stroke::new(1.0, color),
    );
}

/// Area in which a tab's scroll bar is drawn: inset 6 px from the top and
/// bottom edges of the tab content, so the bar ends level with the tab strip
/// instead of touching the panel edges.
pub(super) fn inset_scroll_bar_rect(bounds: Rect) -> Rect {
    let top = bounds.top() + SCROLL_BAR_EDGE_INSET;
    let bottom = (bounds.bottom() - SCROLL_BAR_EDGE_INSET).max(top);
    Rect::from_x_y_ranges(bounds.x_range(), top..=bottom)
}

/// Symmetric empty margins for scrollable pages. The scroll bar lives in
/// the right margin, so content is inset by the same amount on both sides
/// and nothing shifts when the bar appears or disappears.
pub(super) fn scroll_sides(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .inner_margin(Margin::symmetric(SCROLL_GUTTER, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

pub(super) fn section(
    ui: &mut egui::Ui,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    section_sized(ui, title, 0.0, add_contents)
}

pub(super) fn section_sized(
    ui: &mut egui::Ui,
    title: &str,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let response = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(7, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if content_height > 0.0 {
                ui.set_height(content_height);
            }
            ui.label(RichText::new(title).size(12.0).color(GRAY).strong());
            ui.add_space(3.0);
            add_contents(ui);
        });
    ui.add_space(2.0);
    response.response.rect
}

/// Section without automatic trailing space, for side-by-side blocks where
/// the gap to the next section is controlled explicitly in pixels.
pub(super) fn section_inline(
    ui: &mut egui::Ui,
    title: &str,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let response = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(7, 6))
        .show(ui, |ui| {
            // The parent row has zero vertical item spacing; restore the
            // normal internal spacing for the section contents.
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.set_width(ui.available_width());
            ui.set_height(content_height);
            ui.label(RichText::new(title).size(12.0).color(GRAY).strong());
            ui.add_space(3.0);
            add_contents(ui);
        });
    response.response.rect
}

/// Pixel-accurate ellipsis for the custom-painted profile and monitor rows.
pub(super) fn ellipsize(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> (String, bool) {
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    if full.size().x <= max_width {
        return (text.to_owned(), false);
    }

    let ellipsis = "…";
    let ellipsis_width = painter
        .layout_no_wrap(ellipsis.to_owned(), font.clone(), color)
        .size()
        .x;
    if max_width <= ellipsis_width {
        return (ellipsis.to_owned(), true);
    }

    let chars: Vec<char> = text.chars().collect();
    let mut low = 0;
    let mut high = chars.len();
    while low < high {
        let middle = (low + high).div_ceil(2);
        let mut candidate: String = chars[..middle].iter().collect();
        candidate.push('…');
        let width = painter
            .layout_no_wrap(candidate, font.clone(), color)
            .size()
            .x;
        if width <= max_width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }

    let mut result: String = chars[..low].iter().collect();
    result.push('…');
    (result, true)
}

/// Tooltip that cannot grow beyond the readable width used across the app,
/// even for config-supplied names or long file names without spaces.
pub(super) fn with_wrapped_tooltip(response: egui::Response, lines: &[&str]) -> egui::Response {
    if lines.is_empty() {
        return response;
    }
    let show = |ui: &mut egui::Ui| {
        ui.set_max_width(TOOLTIP_WIDTH);
        for line in lines {
            ui.label(*line);
        }
    };
    response.on_hover_ui(show).on_disabled_hover_ui(show)
}

/// Profile-row tooltip anchored to the row instead of following the pointer.
/// The name sits above the row and the image name below it, so both stay
/// visible while the cursor is anywhere over the profile and never overlap.
pub(super) fn show_row_tooltip(
    ui: &egui::Ui,
    response: &egui::Response,
    row_rect: Rect,
    text: &str,
    above: bool,
) {
    let mut tooltip = egui::Tooltip::always_open(
        ui.ctx().clone(),
        response.layer_id,
        response.id.with(if above {
            "tooltip_above"
        } else {
            "tooltip_below"
        }),
        row_rect,
    )
    .gap(6.0)
    .width(TOOLTIP_WIDTH);
    tooltip.popup = tooltip.popup.align(if above {
        egui::RectAlign::TOP_START
    } else {
        egui::RectAlign::BOTTOM_START
    });
    tooltip.show(|ui| {
        ui.set_max_width(TOOLTIP_WIDTH);
        ui.label(text);
    });
}

/// Same hover delay/stillness rules as egui's normal tooltips, but keeps the
/// two row tooltips independent so both can be shown together.
pub(super) fn profile_tooltips_ready(ui: &egui::Ui, response: &egui::Response) -> bool {
    let armed_id = response.id.with("profile_tooltip_armed");
    if !response.hovered() || egui::DragAndDrop::has_any_payload(ui.ctx()) {
        ui.ctx().data_mut(|data| data.remove::<bool>(armed_id));
        return false;
    }

    let interaction = ui.style().interaction.clone();
    let (still, scrolling, since_scroll, since_move, since_click) = ui.input(|input| {
        (
            input.pointer.is_still(),
            input.is_scrolling(),
            input.time_since_last_scroll(),
            input.pointer.time_since_last_movement(),
            input.pointer.time_since_last_click(),
        )
    });

    // A click or right-click should hide the tooltip instead of pinning it.
    if since_click < since_move + 0.1 {
        ui.ctx().data_mut(|data| data.remove::<bool>(armed_id));
        return false;
    }

    if ui
        .ctx()
        .data(|data| data.get_temp::<bool>(armed_id).unwrap_or(false))
    {
        return true;
    }

    let delay = interaction.tooltip_delay;
    if interaction.show_tooltips_only_when_still && (!still || scrolling) {
        ui.ctx().request_repaint();
        return false;
    }

    let elapsed = since_scroll.min(since_move);
    if elapsed < delay {
        ui.ctx().request_repaint_after_secs(delay - elapsed);
        return false;
    }

    ui.ctx().data_mut(|data| data.insert_temp(armed_id, true));
    true
}

pub(super) fn step_button(ui: &mut egui::Ui, label: &str, hover: &str) -> bool {
    ui.add_sized(
        [22.0, 22.0],
        egui::Button::new(RichText::new(label).size(13.0)),
    )
    .on_hover_text(hover)
    .clicked()
}

/// Min / default / max labels under a slider. No fake tick marks.
pub(super) fn slider_endpoints(ui: &mut egui::Ui, min: &str, default: &str, max: &str) {
    let text = |value: &str| RichText::new(value).size(10.5).color(GRAY);
    ui.columns(3, |columns| {
        columns[0].label(text(min));
        columns[1].with_layout(Layout::top_down(Align::Center), |ui| {
            ui.label(text(default));
        });
        columns[2].with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(text(max));
        });
    });
}

/// One axis of the placement control: the axis label sits above a full-width
/// slider, followed by min/default/max labels and precise step controls.
pub(super) fn axis_control(ui: &mut egui::Ui, label: &str, value: &mut i32, min: i32, max: i32) {
    ui.label(RichText::new(label).size(11.5).color(GRAY).strong());
    ui.spacing_mut().slider_width = ui.available_width();
    // The slider moves in 10 px steps, but the precise value from +/- or the
    // text field must survive. Never let the slider round `value` on its own:
    // give it a quantized local copy and write back only real user changes.
    let mut slider_value =
        ((*value as f32 / 10.0).round() * 10.0).clamp(min as f32, max as f32) as i32;
    let slider_response = ui.add(
        egui::Slider::new(&mut slider_value, min..=max)
            .show_value(false)
            .step_by(10.0),
    );
    if slider_response.changed() {
        *value = slider_value;
    }
    let min_label = min.to_string();
    let max_label = max.to_string();
    slider_endpoints(ui, &min_label, "0", &max_label);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        stepper_i32(ui, value, min, max);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_sized([52.0, 22.0], egui::Button::new("Reset"))
                .clicked()
            {
                *value = 0;
            }
        });
    });
}

/// Numeric field with explicit step buttons. `DragValue` keeps text editing,
/// but its drag-to-change behavior is disabled with zero speed. The cursor is
/// forced to a text cursor so the field does not look like a resize handle.
pub(super) fn stepper_i32(ui: &mut egui::Ui, value: &mut i32, min: i32, max: i32) {
    if step_button(ui, "−", "Decrease") {
        *value = step_i32(*value, -1, min, max);
    }
    ui.add_sized(
        [64.0, 22.0],
        egui::DragValue::new(value)
            .range(min..=max)
            .clamp_existing_to_range(false)
            .speed(0.0)
            .suffix(" px"),
    )
    .on_hover_cursor(egui::CursorIcon::Text);
    if step_button(ui, "+", "Increase") {
        *value = step_i32(*value, 1, min, max);
    }
}

fn step_i32(value: i32, delta: i32, min: i32, max: i32) -> i32 {
    let next = value.saturating_add(delta);
    if value < min || value > max {
        // Preserve an out-of-range saved value (no monitor to clamp against)
        // and keep the step direction; clamp only inside the normal range.
        next
    } else {
        next.clamp(min, max)
    }
}

pub(super) fn stepper_f32(ui: &mut egui::Ui, value: &mut f32, min: f32, max: f32, step: f32) {
    if step_button(ui, "−", "Decrease") {
        *value = ((*value - step).max(min) * 100.0).round() / 100.0;
    }
    ui.add_sized(
        [64.0, 22.0],
        egui::DragValue::new(value)
            .range(min..=max)
            .speed(0.0)
            .fixed_decimals(2)
            .suffix("×"),
    )
    .on_hover_cursor(egui::CursorIcon::Text);
    if step_button(ui, "+", "Increase") {
        *value = ((*value + step).min(max) * 100.0).round() / 100.0;
    }
}

/// Thin-bordered drop-down used by every combo box in the app.
///
/// The closed button shows `selected_text`; when the popup is open,
/// `build_items` is called once to produce the rows, so closed combo boxes do
/// not allocate item lists every frame. The popup uses a flat 1 px frame,
/// keeps at most [`COMBO_VISIBLE_ROWS`] rows visible and scrolls exactly one
/// row per wheel notch. The thin scrollbar lives in a right-side gutter that
/// is reserved only while the list actually scrolls. Returns the newly chosen
/// value when the user clicks an item.
pub(super) fn thin_combo<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: f32,
    selected: T,
    selected_text: &str,
    build_items: impl FnOnce() -> Vec<(T, String)>,
) -> Option<T> {
    let ctx = ui.ctx().clone();
    let enabled = ui.is_enabled();
    let button_id = ui.make_persistent_id((id_salt, "combo_button"));
    let popup_id = button_id.with("combo_popup");

    let (rect, _) = ui.allocate_exact_size(vec2(width, COMBO_HEIGHT), Sense::hover());
    let response = ui.interact(rect, button_id, Sense::click());
    if enabled && response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let is_open = egui::Popup::is_id_open(&ctx, popup_id);

    let visuals = ui.visuals().clone();
    let widget = if !enabled {
        visuals.widgets.noninteractive
    } else if is_open {
        visuals.widgets.open
    } else if response.is_pointer_button_down_on() {
        visuals.widgets.active
    } else if response.hovered() {
        visuals.widgets.hovered
    } else {
        visuals.widgets.inactive
    };
    let border = visuals.widgets.noninteractive.bg_stroke.color;

    // Same font as regular egui buttons (Body, 13 px) and as the popup rows,
    // so the closed value matches both the tabs and the list.
    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let font = body_font.clone();
    let text_color = widget.fg_stroke.color;
    let text_left = rect.left() + 7.0;
    let arrow_center = pos2(rect.right() - 11.0, rect.center().y);
    let text_width = (arrow_center.x - 7.0 - text_left).max(0.0);
    let (shown, truncated) = ellipsize(
        ui.painter(),
        selected_text,
        font.clone(),
        text_color,
        text_width,
    );

    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, widget.weak_bg_fill);
    painter.rect_stroke(
        rect.shrink(0.5),
        3.0,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.text(
        pos2(text_left, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &shown,
        font,
        text_color,
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(arrow_center.x - 3.5, arrow_center.y - 2.0),
            pos2(arrow_center.x + 3.5, arrow_center.y - 2.0),
            pos2(arrow_center.x, arrow_center.y + 2.0),
        ],
        text_color,
        Stroke::NONE,
    ));
    let response = if truncated {
        with_wrapped_tooltip(response, &[selected_text])
    } else {
        response
    };

    // The "already scrolled to the selected row" marker lives only while the
    // popup is open.
    let seen_id = popup_id.with("rows_seen");
    if !is_open || !enabled {
        ctx.data_mut(|data| data.remove::<bool>(seen_id));
    }

    let frame = egui::Frame::NONE
        .fill(visuals.panel_fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(3)
        .inner_margin(Margin::same(2));

    let mut chosen = None;
    egui::Popup::menu(&response)
        .id(popup_id)
        .width(rect.width())
        .gap(2.0)
        .frame(frame)
        .show(|ui| {
            ui.set_min_width(ui.available_width());
            let items = build_items();

            let step = COMBO_ROW_HEIGHT + COMBO_ROW_SPACING;
            let list_height = COMBO_VISIBLE_ROWS as f32 * COMBO_ROW_HEIGHT
                + (COMBO_VISIBLE_ROWS - 1) as f32 * COMBO_ROW_SPACING;
            let wheel_multiplier = step / 40.0;
            let content_height = items.len() as f32 * step - COMBO_ROW_SPACING;
            let max_scroll = (content_height - list_height).max(0.0);
            let selected_index = items
                .iter()
                .position(|(value, _)| *value == selected)
                .unwrap_or(0);
            let initial_offset = (selected_index as f32 * step
                - (list_height - COMBO_ROW_HEIGHT) * 0.5)
                .clamp(0.0, max_scroll);

            // Reserve the scrollbar gutter only when the list actually
            // scrolls; otherwise rows fill the whole popup width.
            let scroll_gutter = if items.len() > COMBO_VISIBLE_ROWS {
                SCROLL_BAR_WIDTH + 3.0
            } else {
                0.0
            };

            let first_frame = !ctx.data(|data| data.get_temp::<bool>(seen_id).unwrap_or(false));
            if first_frame {
                ctx.data_mut(|data| data.insert_temp(seen_id, true));
            }

            let mut scroll = egui::ScrollArea::vertical()
                .max_height(list_height)
                .auto_shrink([false, true])
                .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier));
            if first_frame {
                scroll = scroll.vertical_scroll_offset(initial_offset);
            }
            scroll.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = COMBO_ROW_SPACING;
                let row_width = (ui.available_width() - scroll_gutter).max(0.0);
                for (value, label) in &items {
                    let is_selected = *value == selected;
                    let (row_rect, row_response) =
                        ui.allocate_exact_size(vec2(row_width, COMBO_ROW_HEIGHT), Sense::click());
                    let row_visuals = ui.visuals().clone();
                    // Selected rows use the same accent fill and light text as
                    // the rest of egui's selectable items; hovered rows get the
                    // hover fill without changing the text color.
                    let (background, text_color) = if is_selected {
                        (
                            row_visuals.selection.bg_fill,
                            row_visuals.selection.stroke.color,
                        )
                    } else if row_response.hovered() {
                        (
                            row_visuals.widgets.hovered.weak_bg_fill,
                            row_visuals.widgets.inactive.fg_stroke.color,
                        )
                    } else {
                        (
                            Color32::TRANSPARENT,
                            row_visuals.widgets.inactive.fg_stroke.color,
                        )
                    };
                    if background != Color32::TRANSPARENT {
                        ui.painter().rect_filled(row_rect, 2.5, background);
                    }
                    let font = body_font.clone();
                    let text_left = row_rect.left() + 5.0;
                    let (text, truncated) = ellipsize(
                        ui.painter(),
                        label,
                        font.clone(),
                        text_color,
                        (row_rect.right() - 5.0 - text_left).max(0.0),
                    );
                    ui.painter().text(
                        pos2(text_left, row_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &text,
                        font,
                        text_color,
                    );
                    let row_response = row_response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if row_response.clicked() {
                        chosen = Some(*value);
                        ui.close();
                    }
                    if truncated {
                        with_wrapped_tooltip(row_response, &[label]);
                    }
                }
            });
        });

    chosen
}

pub(super) fn paint_texture_fit(
    painter: &egui::Painter,
    bounds: Rect,
    texture: &egui::TextureHandle,
) {
    let size = texture.resolution();
    let (width, height) = geometry::fit_size(
        size[0] as u32,
        size[1] as u32,
        (bounds.width(), bounds.height()),
    );
    if width <= 0.0 || height <= 0.0 {
        return;
    }

    let rect = Rect::from_center_size(bounds.center(), vec2(width, height));
    painter.image(
        texture.id(),
        rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

pub(super) fn image_display_name(image: Option<&str>) -> String {
    image
        .and_then(|value| Path::new(value).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "No image".to_owned())
}
