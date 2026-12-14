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
    Quiet,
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

/// One hit target per row; the text and badge are painted inside it, never over child buttons.
pub(super) fn navigation(
    ui: &mut egui::Ui,
    label: &str,
    count: Option<usize>,
    selected: bool,
) -> egui::Response {
    let p = Palette::of(ui);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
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
        let mut text_right = rect.right() - 12.;
        if let Some(count) = count {
            let text = count.to_string();
            let galley =
                ui.painter()
                    .layout_no_wrap(text, egui::FontId::proportional(11.), p.muted);
            let width = (galley.size().x + 14.).max(26.);
            let badge = egui::Rect::from_center_size(
                egui::pos2(rect.right() - 12. - width / 2., rect.center().y),
                Vec2::new(width, 22.),
            );
            ui.painter().rect_filled(
                badge,
                6,
                if selected {
                    mix(p.selection, p.accent, 0.12)
                } else {
                    p.control
                },
            );
            ui.painter().text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                count.to_string(),
                egui::FontId::proportional(11.),
                if selected { p.accent } else { p.muted },
            );
            text_right = badge.left() - 10.;
        }
        let text_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 16., rect.top()),
            egui::pos2(text_right, rect.bottom()),
        );
        ui.painter()
            .with_clip_rect(text_rect.intersect(ui.clip_rect()))
            .text(
                egui::pos2(text_rect.left(), rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.),
                if selected || response.hovered() {
                    p.text
                } else {
                    p.muted
                },
            );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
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
