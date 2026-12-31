use eframe::egui::{self, Color32, RichText, Stroke, Vec2};

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub canvas: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    pub input: Color32,
    pub control: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub selection: Color32,
    primary: Color32,
    primary_hover: Color32,
    primary_pressed: Color32,
    primary_text: Color32,
}
impl Palette {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                canvas: Color32::from_rgb(17, 22, 30),
                sidebar: Color32::from_rgb(20, 26, 35),
                surface: Color32::from_rgb(26, 33, 44),
                input: Color32::from_rgb(21, 28, 38),
                control: Color32::from_rgb(33, 43, 56),
                hover: Color32::from_rgb(42, 55, 70),
                border: Color32::from_rgb(48, 62, 79),
                text: Color32::from_rgb(225, 233, 243),
                muted: Color32::from_rgb(145, 161, 182),
                accent: Color32::from_rgb(91, 205, 168),
                selection: Color32::from_rgb(28, 49, 46),
                primary: Color32::from_rgb(64, 184, 145),
                primary_hover: Color32::from_rgb(87, 201, 164),
                primary_pressed: Color32::from_rgb(48, 159, 125),
                primary_text: Color32::from_rgb(9, 31, 25),
            }
        } else {
            Self {
                canvas: Color32::from_rgb(247, 249, 252),
                sidebar: Color32::from_rgb(239, 243, 248),
                surface: Color32::WHITE,
                input: Color32::from_rgb(241, 245, 250),
                control: Color32::from_rgb(234, 240, 247),
                hover: Color32::from_rgb(223, 232, 242),
                border: Color32::from_rgb(207, 218, 231),
                text: Color32::from_rgb(33, 48, 66),
                muted: Color32::from_rgb(100, 117, 138),
                accent: Color32::from_rgb(23, 130, 101),
                selection: Color32::from_rgb(219, 237, 230),
                primary: Color32::from_rgb(25, 133, 103),
                primary_hover: Color32::from_rgb(20, 116, 89),
                primary_pressed: Color32::from_rgb(15, 98, 76),
                primary_text: Color32::WHITE,
            }
        }
    }
    pub fn of(ui: &egui::Ui) -> Self {
        Self::new(ui.visuals().dark_mode)
    }
}

pub(super) fn apply(style: &mut egui::Style, animations: bool) {
    let p = Palette::new(style.visuals.dark_mode);
    style.spacing.item_spacing = Vec2::new(10., 10.);
    style.spacing.button_padding = Vec2::new(12., 7.);
    style.spacing.interact_size.y = 32.;
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(27.));
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(14.));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(13.));
    style.animation_time = if animations { 0.14 } else { 0. };
    let v = &mut style.visuals;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.muted);
    v.panel_fill = p.canvas;
    v.window_fill = p.surface;
    v.extreme_bg_color = p.input;
    v.text_edit_bg_color = Some(p.input);
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1., p.accent);
    v.window_stroke = Stroke::new(1., p.border);
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.menu_corner_radius = egui::CornerRadius::same(8);
    v.hyperlink_color = p.accent;
    for (widget, fill, border, text) in [
        (&mut v.widgets.noninteractive, p.surface, p.border, p.muted),
        (&mut v.widgets.inactive, p.control, p.border, p.text),
        (
            &mut v.widgets.hovered,
            p.hover,
            mix(p.border, p.accent, 0.45),
            p.text,
        ),
        (&mut v.widgets.active, p.selection, p.accent, p.text),
        (&mut v.widgets.open, p.selection, p.accent, p.text),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1., border);
        widget.fg_stroke = Stroke::new(1., text);
        widget.corner_radius = egui::CornerRadius::same(7);
        widget.expansion = 0.;
    }
}

#[derive(Clone, Copy)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    Destructive,
    Quiet,
}

/// Centered modal sizing and spacing shared by AppVault dialogs.
pub(super) fn modal<R>(
    ctx: &egui::Context,
    id: &'static str,
    preferred_width: f32,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::ModalResponse<R> {
    let inner_width = (ctx.content_rect().width() - 32. - 44.).clamp(1., preferred_width - 44.);
    egui::Modal::new(egui::Id::unique(id))
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(22))
        .backdrop_color(Color32::from_black_alpha(150))
        .show(ctx, |ui| {
            ui.set_width(inner_width);
            contents(ui)
        })
}

/// Shared title, optional supporting line, and dismiss control.
pub(super) fn dialog_header(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    can_close: bool,
) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(title).size(20.).strong()).truncate());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = action(ui, "×", ButtonKind::Quiet, can_close)
                .on_hover_text("Close")
                .clicked();
        });
    });
    if let Some(subtitle) = subtitle {
        ui.add(egui::Label::new(RichText::new(subtitle).small().weak()).truncate());
    }
    ui.separator();
    close
}

/// A fixed-height footer row. Actions are placed right-to-left.
pub(super) fn dialog_footer<R>(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.separator();
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), ui.spacing().interact_size.y + 8.),
        egui::Layout::right_to_left(egui::Align::Center),
        contents,
    )
    .inner
}

/// Shortened user-facing path; callers retain the full value in tooltips/details.
pub(super) fn display_path(path: &std::path::Path) -> String {
    path.strip_prefix(crate::config::home()).map_or_else(
        |_| path.display().to_string(),
        |rest| {
            std::path::PathBuf::from("~")
                .join(rest)
                .display()
                .to_string()
        },
    )
}

pub(super) fn technical_details(
    ui: &mut egui::Ui,
    title: &str,
    contents: impl FnOnce(&mut egui::Ui),
) {
    ui.collapsing(title, contents);
}

pub(super) fn information_card(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    let palette = Palette::of(ui);
    egui::Frame::new()
        .fill(palette.input)
        .stroke(Stroke::new(1., palette.border))
        .corner_radius(10)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            contents(ui);
        });
}

pub(super) fn application_card(
    ui: &mut egui::Ui,
    name: &str,
    path: &std::path::Path,
    icon: Option<&egui::TextureHandle>,
) {
    information_card(ui, |ui| {
        ui.horizontal(|ui| {
            let size = 42.;
            if let Some(icon) = icon {
                ui.add(egui::Image::new(icon).fit_to_exact_size(Vec2::splat(size)));
            } else {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
                let color = Palette::of(ui).accent;
                ui.painter()
                    .rect_filled(rect, 9, color.gamma_multiply(0.18));
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    name.chars()
                        .next()
                        .unwrap_or('A')
                        .to_uppercase()
                        .to_string(),
                    egui::FontId::proportional(size * 0.48),
                    color,
                );
            }
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                ui.add(
                    egui::Label::new(RichText::new(display_path(path)).small().weak()).truncate(),
                )
                .on_hover_text(path.display().to_string());
            });
        });
    });
}

pub(super) fn status_banner(ui: &mut egui::Ui, message: &str, warning: bool) {
    let palette = Palette::of(ui);
    let color = if warning {
        ui.visuals().warn_fg_color
    } else {
        palette.accent
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1., color.gamma_multiply(0.35)))
        .corner_radius(8)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(message).color(color)).wrap());
        });
}

pub(super) fn progress_bar(ui: &mut egui::Ui, fraction: Option<f32>, animate: bool) {
    let palette = Palette::of(ui);
    if let Some(fraction) = fraction {
        ui.add(
            egui::ProgressBar::new(fraction)
                .desired_width(ui.available_width())
                .desired_height(8.)
                .fill(palette.accent),
        );
        return;
    }
    let (track, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.), egui::Sense::hover());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, "Working"));
    ui.painter().rect_filled(track, 4, palette.control);
    let offset = if animate {
        ui.ctx().request_repaint();
        let time = ui.input(|input| input.time);
        (0.5 - 0.5 * (time * 3.).cos()) as f32
    } else {
        0.5
    };
    let left = track.left() + track.width() * 0.72 * offset;
    let segment = egui::Rect::from_min_size(
        egui::pos2(left, track.top()),
        Vec2::new(track.width() * 0.28, track.height()),
    );
    ui.painter().rect_filled(segment, 4, palette.accent);
}

/// Style actual egui buttons so native focus, disabled state and clicks are retained.
pub(super) fn action(
    ui: &mut egui::Ui,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
) -> egui::Response {
    let p = Palette::of(ui);
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        match kind {
            ButtonKind::Primary => {
                v.override_text_color = Some(p.primary_text);
                for (widget, fill) in [
                    (&mut v.widgets.inactive, p.primary),
                    (&mut v.widgets.hovered, p.primary_hover),
                    (&mut v.widgets.active, p.primary_pressed),
                    (&mut v.widgets.open, p.primary_pressed),
                ] {
                    widget.bg_fill = fill;
                    widget.weak_bg_fill = fill;
                    widget.bg_stroke = Stroke::new(1., fill);
                    widget.fg_stroke = Stroke::new(1., p.primary_text);
                }
            }
            ButtonKind::Quiet => {
                v.override_text_color = None;
                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.widgets.inactive.bg_stroke = Stroke::NONE;
                v.widgets.inactive.fg_stroke = Stroke::new(1., p.muted);
            }
            ButtonKind::Secondary => {}
            ButtonKind::Destructive => {
                let red = Color32::from_rgb(196, 63, 72);
                v.override_text_color = Some(Color32::WHITE);
                for (widget, fill) in [
                    (&mut v.widgets.inactive, red),
                    (&mut v.widgets.hovered, Color32::from_rgb(218, 76, 84)),
                    (&mut v.widgets.active, Color32::from_rgb(165, 49, 58)),
                    (&mut v.widgets.open, Color32::from_rgb(165, 49, 58)),
                ] {
                    widget.bg_fill = fill;
                    widget.weak_bg_fill = fill;
                    widget.bg_stroke = Stroke::new(1., fill);
                    widget.fg_stroke = Stroke::new(1., Color32::WHITE);
                }
            }
        }
        let text = if matches!(kind, ButtonKind::Primary) {
            RichText::new(label).strong()
        } else {
            RichText::new(label)
        };
        ui.add_enabled(
            enabled,
            egui::Button::new(text).min_size(Vec2::new(0., 32.)),
        )
    })
    .inner
}

#[derive(Clone, Copy)]
pub(super) enum NavIcon {
    Applications,
    Updates,
    Store,
    Settings,
}

/// Keep labels available to tooltips and accessibility while painting only icons.
pub(super) fn navigation(
    ui: &mut egui::Ui,
    icon: NavIcon,
    label: &str,
    count: Option<usize>,
    selected: bool,
) -> egui::Response {
    let p = Palette::of(ui);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.), egui::Sense::click());
    let label = count.map_or_else(|| label.to_owned(), |count| format!("{label} ({count})"));
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &label)
    });
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_responsive(response.id.with("hover"), response.hovered());
        let fill = mix(
            if selected { p.selection } else { p.sidebar },
            if selected {
                mix(p.selection, p.hover, 0.35)
            } else {
                p.hover
            },
            hover,
        );
        ui.painter().rect_filled(rect, 8, fill);
        if selected {
            let marker = egui::Rect::from_min_max(
                egui::pos2(rect.left() + 3., rect.top() + 11.),
                egui::pos2(rect.left() + 6., rect.bottom() - 11.),
            );
            ui.painter().rect_filled(marker, 2, p.accent);
        }
        if response.has_focus() {
            ui.painter()
                .rect_stroke(rect, 8, Stroke::new(1., p.accent), egui::StrokeKind::Inside);
        }
        let center = rect.center();
        let stroke = Stroke::new(
            1.7,
            if selected {
                p.accent
            } else if response.hovered() {
                p.text
            } else {
                p.muted
            },
        );
        let point = |x, y| center + Vec2::new(x, y);
        let painter = ui.painter();
        match icon {
            NavIcon::Applications => {
                for x in [-6., 6.] {
                    for y in [-6., 6.] {
                        painter.rect_stroke(
                            egui::Rect::from_center_size(point(x, y), Vec2::splat(8.)),
                            2,
                            stroke,
                            egui::StrokeKind::Inside,
                        );
                    }
                }
            }
            NavIcon::Updates => {
                painter.line_segment([point(0., -10.), point(0., 3.)], stroke);
                painter.add(egui::Shape::line(
                    vec![point(-5., -2.), point(0., 3.), point(5., -2.)],
                    stroke,
                ));
                painter.add(egui::Shape::line(
                    vec![
                        point(-9., 4.),
                        point(-9., 10.),
                        point(9., 10.),
                        point(9., 4.),
                    ],
                    stroke,
                ));
            }
            NavIcon::Store => {
                painter.rect_stroke(
                    egui::Rect::from_min_max(point(-9., -4.), point(9., 10.)),
                    2,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                painter.add(egui::Shape::line(
                    vec![
                        point(-4., -4.),
                        point(-4., -9.),
                        point(4., -9.),
                        point(4., -4.),
                    ],
                    stroke,
                ));
            }
            NavIcon::Settings => {
                for (x, y) in [(-4., -7.), (4., 0.), (-2., 7.)] {
                    painter.line_segment([point(-10., y), point(x - 3., y)], stroke);
                    painter.line_segment([point(x + 3., y), point(10., y)], stroke);
                    painter.circle_stroke(point(x, y), 3., stroke);
                }
            }
        }
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

pub(super) fn overflow<R>(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui) -> R) {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::splat(4.);
        ui.spacing_mut().interact_size = Vec2::splat(28.);
        let button = egui::Button::new(RichText::new("•••").color(Palette::of(ui).muted))
            .min_size(Vec2::splat(28.))
            .frame_when_inactive(false)
            .corner_radius(6);
        egui::containers::menu::MenuButton::from_button(button).ui(ui, contents);
    });
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let blend = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color32::from_rgb(
        blend(a.r(), b.r()),
        blend(a.g(), b.g()),
        blend(a.b(), b.b()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_paints_icons_without_labels_or_counts() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_width(48.);
                for icon in [
                    NavIcon::Applications,
                    NavIcon::Updates,
                    NavIcon::Store,
                    NavIcon::Settings,
                ] {
                    let response =
                        navigation(ui, icon, "Accessible navigation label", Some(8), true);
                    assert!(response.rect.width() >= 40.);
                    assert_eq!(response.rect.height(), 44.);
                }
            });
        });
        assert!(output.shapes.len() > 4);
        assert!(
            output
                .shapes
                .iter()
                .all(|shape| !matches!(&shape.shape, egui::Shape::Text(_)))
        );
        output.drop_without_applying_deltas();
    }
}
