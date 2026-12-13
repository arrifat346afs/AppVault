use crate::{
    config::Config,
    model::{AppRecord, SourceKind, UpdateSource, UpdateState},
    tasks::{Backend, Command, Event},
    updater::Progress,
};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

const ACCENT: Color32 = Color32::from_rgb(64, 184, 145);
#[derive(Clone, Copy, PartialEq)]
enum Page {
    All,
    Updates,
    Integrated,
    Unintegrated,
    Unknown,
    Settings,
}
impl Page {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All Applications",
            Self::Updates => "Updates Available",
            Self::Integrated => "Integrated Applications",
            Self::Unintegrated => "Not Integrated",
            Self::Unknown => "Unknown Update Sources",
            Self::Settings => "Settings",
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Size,
    Version,
    Modified,
    Updates,
}
impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Size => "Size",
            Self::Version => "Version",
            Self::Modified => "Last modified",
            Self::Updates => "Update availability",
        }
    }
}
enum Confirm {
    Remove(AppRecord),
    Rollback(AppRecord),
    Executable(AppRecord),
}
struct SourceEditor {
    release_tag: String,
    fingerprint: String,
    id: String,
    name: String,
    kind: SourceKind,
    url: String,
    pattern: String,
    version: String,
    checksum: String,
    verified: bool,
}
pub struct AppVault {
    backend: Backend,
    config: Config,
    apps: Vec<AppRecord>,
    page: Page,
    search: String,
    sort: Sort,
    descending: bool,
    selected: Option<String>,
    scanning: bool,
    progress: HashMap<String, Progress>,
    textures: HashMap<String, egui::TextureHandle>,
    requested: HashSet<String>,
    source: Option<SourceEditor>,
    confirm: Option<Confirm>,
    directory: String,
    toast: Option<(String, bool, Instant)>,
    notifications: Vec<(String, bool)>,
    show_notifications: bool,
}
impl AppVault {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config) -> anyhow::Result<Self> {
        let ctx = cc.egui_ctx.clone();
        let backend = Backend::start(config.clone(), move || ctx.request_repaint())?;
        let directory = config.directory.to_string_lossy().into_owned();
        let mut this = Self {
            backend,
            config,
            apps: vec![],
            page: Page::All,
            search: String::new(),
            sort: Sort::Name,
            descending: false,
            selected: None,
            scanning: false,
            progress: HashMap::new(),
            textures: HashMap::new(),
            requested: HashSet::new(),
            source: None,
            confirm: None,
            directory,
            toast: None,
            notifications: vec![],
            show_notifications: false,
        };
        this.theme(&cc.egui_ctx);
        #[cfg(feature = "ui-smoke")]
        if let Ok(view) = std::env::var("APPVAULT_SMOKE_VIEW") {
            match view.as_str() {
                "settings" => this.page = Page::Settings,
                "list" => this.config.grid = false,
                _ => {}
            }
            if view == "details" {
                this.selected = Some(std::env::var("APPVAULT_SMOKE_APP_ID").unwrap_or_default());
            }
        }
        Ok(this)
    }
    fn theme(&mut self, ctx: &egui::Context) {
        ctx.set_theme(match self.config.theme.as_str() {
            "dark" => egui::ThemePreference::Dark,
            "light" => egui::ThemePreference::Light,
            _ => egui::ThemePreference::System,
        });
        let mut style = (*ctx.global_style()).clone();
        style.spacing.item_spacing = Vec2::new(10., 10.);
        style.spacing.button_padding = Vec2::new(13., 8.);
        style.spacing.interact_size.y = 34.;
        style
            .text_styles
            .insert(egui::TextStyle::Heading, egui::FontId::proportional(27.));
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(14.));
        style.animation_time = if self.config.animations { 0.13 } else { 0. };
        let dark = style.visuals.dark_mode;
        style.visuals.selection.bg_fill = ACCENT.gamma_multiply(if dark { 0.4 } else { 0.22 });
        style.visuals.selection.stroke = Stroke::new(1., ACCENT);
        style.visuals.panel_fill = if dark {
            Color32::from_rgb(19, 23, 30)
        } else {
            Color32::from_rgb(247, 249, 250)
        };
        style.visuals.window_fill = if dark {
            Color32::from_rgb(27, 32, 41)
        } else {
            Color32::WHITE
        };
        for v in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
        ] {
            v.corner_radius = egui::CornerRadius::same(8);
        }
        ctx.set_global_style(style);
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.backend.rx.try_recv() {
            match e {
                Event::Snapshot(apps) => {
                    for a in &apps {
                        if self
                            .apps
                            .iter()
                            .find(|p| p.id == a.id)
                            .is_some_and(|p| p.modified_ns != a.modified_ns || p.inode != a.inode)
                        {
                            self.textures.remove(&a.id);
                            self.requested.remove(&a.id);
                        }
                    }
                    self.apps = apps;
                    self.textures
                        .retain(|id, _| self.apps.iter().any(|a| &a.id == id));
                    self.requested
                        .retain(|id| self.apps.iter().any(|a| &a.id == id));
                    if self
                        .selected
                        .as_ref()
                        .is_some_and(|id| !self.apps.iter().any(|a| &a.id == id))
                    {
                        self.selected = None;
                    }
                }
                Event::Scanning(s) => {
                    self.scanning = s;
                    if !s {
                        self.textures.clear();
                        self.requested.clear();
                    }
                }
                Event::Config(c) => {
                    self.directory = c.directory.to_string_lossy().into_owned();
                    self.config = c;
                }
                Event::Notice(text, error) => {
                    self.notifications.push((text.clone(), error));
                    if self.notifications.len() > 100 {
                        self.notifications.remove(0);
                    }
                    self.toast = Some((text, error, Instant::now()));
                }
                Event::Progress(id, p) => {
                    self.progress.insert(id, p);
                }
                Event::Finished(id) => {
                    self.progress.remove(&id);
                }
                Event::Icon(id, bytes, size) => {
                    self.textures.insert(
                        id.clone(),
                        ctx.load_texture(
                            id,
                            egui::ColorImage::from_rgba_unmultiplied(size, &bytes),
                            egui::TextureOptions::LINEAR,
                        ),
                    );
                }
            }
        }
    }
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(16, 24))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    logo(ui, 32.);
                    ui.label(RichText::new("AppVault").strong().size(23.));
                });
                ui.add_space(8.);
                ui.label(
                    RichText::new("YOUR APPIMAGES, IN ONE PLACE")
                        .size(9.)
                        .weak(),
                );
                ui.add_space(30.);
                ui.label(RichText::new("LIBRARY").size(10.).weak());
                ui.add_space(4.);
                for p in [
                    Page::All,
                    Page::Updates,
                    Page::Integrated,
                    Page::Unintegrated,
                    Page::Unknown,
                ] {
                    let count = self
                        .apps
                        .iter()
                        .filter(|a| match p {
                            Page::All => true,
                            Page::Updates => a.update_state == UpdateState::Available,
                            Page::Integrated => a.integrated(),
                            Page::Unintegrated => !a.integrated(),
                            Page::Unknown => a.source.as_ref().is_none_or(|s| !s.verified),
                            _ => false,
                        })
                        .count();
                    let active = self.page == p;
                    let text = format!(
                        "{}   {count}",
                        match p {
                            Page::Integrated => "Integrated",
                            Page::Unknown => "Unknown sources",
                            _ => p.label(),
                        }
                    );
                    let r = ui.add_sized(
                        [204., 40.],
                        egui::Button::new(RichText::new(text).color(if active {
                            ACCENT
                        } else {
                            ui.visuals().text_color()
                        }))
                        .selected(active)
                        .frame(active),
                    );
                    if r.clicked() {
                        self.page = p;
                    }
                }
                ui.add_space(24.);
                ui.separator();
                ui.add_space(8.);
                if ui
                    .add_sized(
                        [204., 40.],
                        egui::Button::new("Settings")
                            .selected(self.page == Page::Settings)
                            .frame(self.page == Page::Settings),
                    )
                    .clicked()
                {
                    self.page = Page::Settings;
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(format!("AppVault {}", env!("CARGO_PKG_VERSION")))
                            .size(11.)
                            .weak(),
                    );
                    ui.label(RichText::new("Native. Local. Yours.").size(12.).weak());
                    ui.add_space(14.);
                    let count = self.apps.len();
                    ui.label(RichText::new(format!("{count} applications discovered")).small());
                    ui.label(
                        RichText::new(self.config.directory.display().to_string())
                            .size(11.)
                            .weak(),
                    )
                    .on_hover_text(self.config.directory.display().to_string());
                });
            });
    }
    fn toolbar_actions(&mut self, ui: &mut egui::Ui) {
        if ui.button("Check for updates").clicked() {
            self.backend.send(Command::Check(None));
        }
        if ui
            .add_enabled(!self.scanning, egui::Button::new("Rescan"))
            .clicked()
        {
            self.backend.send(Command::Scan(false));
        }
    }
    fn view_controls(&mut self, ui: &mut egui::Ui) {
        if ui.selectable_label(!self.config.grid, "List").clicked() {
            self.config.grid = false;
            self.backend.send(Command::SaveConfig(self.config.clone()));
        }
        if ui.selectable_label(self.config.grid, "Grid").clicked() {
            self.config.grid = true;
            self.backend.send(Command::SaveConfig(self.config.clone()));
        }
        if ui
            .small_button(if self.descending { "Desc" } else { "Asc" })
            .clicked()
        {
            self.descending = !self.descending;
        }
        egui::ComboBox::from_id_salt("sort")
            .width(112.)
            .selected_text(self.sort.label())
            .show_ui(ui, |ui| {
                for sort in [
                    Sort::Name,
                    Sort::Size,
                    Sort::Version,
                    Sort::Modified,
                    Sort::Updates,
                ] {
                    ui.selectable_value(&mut self.sort, sort, sort.label());
                }
            });
    }
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let narrow = ui.available_width() < 720.;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(self.page.label()).heading().strong());
                ui.label(RichText::new("A little order for your independent apps.").weak());
            });
            if !narrow {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.toolbar_actions(ui)
                });
            }
        });
        if narrow {
            ui.horizontal_wrapped(|ui| self.toolbar_actions(ui));
        }
        ui.add_space(20.);
        let updates = self
            .apps
            .iter()
            .filter(|a| a.update_state == UpdateState::Available)
            .count();
        if updates > 0 {
            egui::Frame::new()
                .fill(ACCENT.gamma_multiply(0.12))
                .corner_radius(10)
                .inner_margin(16)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{updates} updates ready"))
                                .strong()
                                .color(ACCENT),
                        );
                        if !narrow {
                            ui.label("Keep your applications fresh.");
                        }
                        if ui.button("Update all").clicked() {
                            self.backend.send(Command::UpdateAll);
                        }
                    });
                });
            ui.add_space(16.);
        }
        if narrow {
            ui.add_sized(
                [ui.available_width(), 36.],
                egui::TextEdit::singleline(&mut self.search).hint_text("Search applications…"),
            );
            ui.horizontal_wrapped(|ui| self.view_controls(ui));
        } else {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [ui.available_width().min(350.), 36.],
                    egui::TextEdit::singleline(&mut self.search).hint_text("Search applications…"),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.view_controls(ui)
                });
            });
        }
        ui.add_space(18.);
    }
    fn filtered(&self) -> Vec<AppRecord> {
        let query = self.search.to_lowercase();
        let mut apps: Vec<_> = self
            .apps
            .iter()
            .filter(|a| {
                (a.metadata.name.to_lowercase().contains(&query)
                    || a.path.to_string_lossy().to_lowercase().contains(&query))
                    && match self.page {
                        Page::Updates => a.update_state == UpdateState::Available,
                        Page::Integrated => a.integrated(),
                        Page::Unintegrated => !a.integrated(),
                        Page::Unknown => a.source.as_ref().is_none_or(|s| !s.verified),
                        _ => true,
                    }
            })
            .cloned()
            .collect();
        apps.sort_by(|a, b| {
            let order = match self.sort {
                Sort::Name => a
                    .metadata
                    .name
                    .to_lowercase()
                    .cmp(&b.metadata.name.to_lowercase()),
                Sort::Size => a.size.cmp(&b.size),
                Sort::Modified => a.modified_ns.cmp(&b.modified_ns),
                Sort::Version => crate::providers::compare_versions(
                    a.metadata.version.as_deref().unwrap_or(""),
                    b.metadata.version.as_deref().unwrap_or(""),
                )
                .unwrap_or(std::cmp::Ordering::Equal),
                Sort::Updates => (b.update_state == UpdateState::Available)
                    .cmp(&(a.update_state == UpdateState::Available)),
            };
            let order = order.then_with(|| a.metadata.name.cmp(&b.metadata.name));
            if self.descending {
                order.reverse()
            } else {
                order
            }
        });
        apps
    }
    fn library(&mut self, ui: &mut egui::Ui) {
        self.toolbar(ui);
        let apps = self.filtered();
        if apps.is_empty() {
            ui.add_space(70.);
            ui.vertical_centered(|ui| {
                logo(ui, 64.);
                ui.add_space(20.);
                ui.label(
                    RichText::new(if self.scanning {
                        "Looking for your applications…"
                    } else if self.apps.is_empty() {
                        "Your library starts here"
                    } else {
                        "No matching applications"
                    })
                    .size(23.)
                    .strong(),
                );
                ui.add_space(8.);
                ui.label(if self.apps.is_empty() {
                    format!("Place AppImages in {}", self.config.directory.display())
                } else {
                    "Try another search or library filter.".into()
                });
                ui.label(RichText::new("Files stay exactly where you put them.").weak());
                ui.add_space(20.);
                if ui.button("Open application folder").clicked() {
                    self.backend
                        .send(Command::OpenFolder(self.config.directory.clone()));
                }
                if ui.button("Choose a different folder").clicked() {
                    self.page = Page::Settings;
                }
            });
            return;
        }
        let columns = if self.config.grid {
            ((ui.available_width() + 12.) / 265.).floor().max(1.) as usize
        } else {
            1
        };
        let height = if self.config.grid {
            224. + (self.config.icon_size - 48.).max(0.)
        } else {
            100.
        };
        let width = (ui.available_width() - (columns - 1) as f32 * 12.) / columns as f32;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, height, apps.len().div_ceil(columns), |ui, rows| {
                for row in rows {
                    ui.horizontal_top(|ui| {
                        for app in apps.iter().skip(row * columns).take(columns) {
                            ui.allocate_ui_with_layout(
                                Vec2::new(width, height),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    self.card(ui, app, width, self.config.grid);
                                },
                            );
                        }
                    });
                }
            });
    }
    fn icon(&mut self, ui: &mut egui::Ui, app: &AppRecord, size: f32) {
        if let Some(texture) = self.textures.get(&app.id) {
            ui.add(egui::Image::new(texture).fit_to_exact_size(Vec2::splat(size)));
        } else {
            if let Some(path) = &app.metadata.icon
                && self.requested.insert(app.id.clone())
            {
                self.backend
                    .send(Command::LoadIcon(app.id.clone(), path.clone()));
            }
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
            let hash = app.id.as_bytes().first().copied().unwrap_or(0);
            let color = Color32::from_rgb(65 + hash % 90, 95 + hash % 70, 125 + hash % 80);
            ui.painter()
                .rect_filled(rect, 12, color.gamma_multiply(0.22));
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                app.metadata
                    .name
                    .chars()
                    .next()
                    .unwrap_or('A')
                    .to_uppercase()
                    .to_string(),
                egui::FontId::proportional(size * 0.5),
                color,
            );
        }
    }
    fn card(&mut self, ui: &mut egui::Ui, app: &AppRecord, width: f32, grid: bool) {
        let selected = self.selected.as_ref() == Some(&app.id);
        let ctx = ui.ctx().clone();
        let hover = ctx.animate_bool(
            egui::Id::unique(("card-hover", &app.id)),
            ui.rect_contains_pointer(ui.available_rect_before_wrap()),
        );
        let fill = ui.visuals().window_fill;
        let frame = egui::Frame::new()
            .fill(fill.gamma_multiply(1. + hover * 0.06))
            .stroke(Stroke::new(
                1.,
                if selected {
                    ACCENT
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke.color
                },
            ))
            .corner_radius(12)
            .inner_margin(16);
        let r = frame.show(ui, |ui| {
            ui.set_width((width - 34.).max(100.));
            ui.set_min_height(if grid { 180. } else { 62. });
            if grid {
                ui.horizontal(|ui| {
                    self.icon(ui, app, self.config.icon_size);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        ui.menu_button("•••", |ui| self.context_menu(ui, app));
                    });
                });
                ui.add_space(7.);
                if ui
                    .add(
                        egui::Label::new(RichText::new(&app.metadata.name).strong().size(17.))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .clicked()
                {
                    self.selected = Some(app.id.clone());
                }
                ui.label(
                    RichText::new(format!(
                        "{}  ·  {}",
                        app.metadata.version.as_deref().unwrap_or("Unknown version"),
                        size_label(app.size)
                    ))
                    .size(12.)
                    .weak(),
                );
                ui.horizontal(|ui| {
                    status(ui, app);
                    ui.label(
                        RichText::new(if app.integrated() {
                            "Integrated"
                        } else {
                            "Not integrated"
                        })
                        .size(10.)
                        .weak(),
                    );
                });
                self.download_or_actions(ui, app);
            } else {
                ui.horizontal(|ui| {
                    self.icon(ui, app, 42.);
                    ui.vertical(|ui| {
                        if ui
                            .selectable_label(selected, RichText::new(&app.metadata.name).strong())
                            .clicked()
                        {
                            self.selected = Some(app.id.clone());
                        }
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  {}  ·  {}",
                                app.metadata.version.as_deref().unwrap_or("Unknown version"),
                                size_label(app.size),
                                if app.integrated() {
                                    "Integrated"
                                } else {
                                    "Not integrated"
                                }
                            ))
                            .small()
                            .weak(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.download_or_actions(ui, app);
                        status(ui, app);
                    });
                });
            }
        });
        r.response.context_menu(|ui| {
            self.context_menu(ui, app);
        });
        if r.response.interact(egui::Sense::click()).clicked() {
            self.selected = Some(app.id.clone());
        }
    }
    fn download_or_actions(&mut self, ui: &mut egui::Ui, app: &AppRecord) {
        if let Some(p) = self.progress.get(&app.id).cloned() {
            let fraction = p
                .total
                .filter(|n| *n > 0)
                .map(|n| p.downloaded as f32 / n as f32)
                .unwrap_or(0.);
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(ui.available_width().min(180.) - 40.)
                        .animate(self.config.animations)
                        .text(&p.phase),
                );
                if ui
                    .small_button("×")
                    .on_hover_text("Cancel download")
                    .clicked()
                {
                    self.backend.send(Command::Cancel(app.id.clone()));
                }
            });
            ui.label(
                RichText::new(format!(
                    "{}  ·  {}/s",
                    size_label(p.downloaded),
                    size_label(p.bytes_per_second as u64)
                ))
                .size(10.)
                .weak(),
            );
        } else {
            ui.horizontal(|ui| {
                if ui.button("Launch").clicked() {
                    self.launch(app);
                }
                if app.update_state == UpdateState::Available
                    && ui
                        .add(egui::Button::new(RichText::new("Update").color(ACCENT)))
                        .clicked()
                {
                    self.backend.send(Command::Update(app.id.clone()));
                }
            });
        }
    }
    fn launch(&mut self, app: &AppRecord) {
        if !app.executable {
            self.confirm = Some(Confirm::Executable(app.clone()));
        } else {
            self.backend.send(Command::Launch(app.id.clone(), false));
        }
    }
    fn context_menu(&mut self, ui: &mut egui::Ui, app: &AppRecord) {
        for (label, cmd) in [
            ("Check for updates", Command::Check(Some(app.id.clone()))),
            ("Open file location", Command::OpenLocation(app.id.clone())),
        ] {
            if ui.button(label).clicked() {
                self.backend.send(cmd);
                ui.close();
            }
        }
        if ui.button("Configure update source").clicked() {
            self.edit_source(app);
            ui.close();
        }
        if !app.integrated() && ui.button("Create desktop entry").clicked() {
            self.backend.send(Command::Integrate(app.id.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(RichText::new("Remove application…").color(Color32::from_rgb(223, 106, 102)))
            .clicked()
        {
            self.confirm = Some(Confirm::Remove(app.clone()));
            ui.close();
        }
    }
    fn details(&mut self, ui: &mut egui::Ui, app: &AppRecord) {
        egui::Frame::new().inner_margin(20).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("APPLICATION DETAILS").size(10.).weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").clicked() {
                        self.selected = None;
                    }
                });
            });
            ui.add_space(18.);
            self.icon(ui, app, 64.);
            ui.add_space(12.);
            ui.heading(&app.metadata.name);
            ui.label(
                app.metadata
                    .description
                    .as_deref()
                    .unwrap_or("No description available"),
            );
            ui.add_space(12.);
            self.download_or_actions(ui, app);
            ui.add_space(12.);
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("details-scroll")
                .show(ui, |ui| {
                    detail(ui, "Installed version", app.metadata.version.as_deref());
                    detail(
                        ui,
                        "Latest version",
                        app.release.as_ref().map(|r| r.version.as_str()),
                    );
                    detail(ui, "Update status", Some(app.update_state.label()));
                    detail(
                        ui,
                        "Publisher / developer",
                        app.metadata.developer.as_deref(),
                    );
                    detail(ui, "Architecture", Some(&app.metadata.architecture));
                    detail(ui, "File size", Some(&size_label(app.size)));
                    let time = chrono::DateTime::from_timestamp(
                        (app.modified_ns / 1_000_000_000) as i64,
                        0,
                    )
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    });
                    detail(ui, "Last modified", time.as_deref());
                    detail(ui, "Location", app.path.to_str());
                    detail(
                        ui,
                        "Desktop entry",
                        if app.integrated() {
                            None
                        } else {
                            Some("Not integrated")
                        },
                    );
                    for p in &app.desktop_entries {
                        ui.label(RichText::new(p.display().to_string()).small());
                        ui.label(
                            RichText::new(if app.managed_desktop_entries.contains(p) {
                                "Created by AppVault"
                            } else {
                                "Managed externally / retained"
                            })
                            .small()
                            .weak(),
                        );
                    }
                    detail(ui, "License", app.metadata.license.as_deref());
                    let categories = app.metadata.categories.join(", ");
                    detail(ui, "Categories", Some(&categories));
                    let mime_types = app.metadata.mime_types.join(", ");
                    detail(ui, "MIME types", Some(&mime_types));
                    detail(ui, "Source repository", app.metadata.repository.as_deref());
                    detail(ui, "Official website", app.metadata.website.as_deref());
                    detail(
                        ui,
                        "Update mechanism",
                        app.source.as_ref().map(|s| kind_label(&s.kind)),
                    );
                    detail(
                        ui,
                        "Download source",
                        app.source.as_ref().map(|s| s.url.as_str()),
                    );
                    detail(
                        ui,
                        "Embedded update information",
                        app.metadata.update_info.as_deref(),
                    );
                    if let Some(e) = &app.error {
                        ui.colored_label(Color32::from_rgb(223, 106, 102), e);
                    }
                    for w in &app.metadata.warnings {
                        ui.label(RichText::new(w).small().weak());
                    }
                    ui.add_space(10.);
                    ui.separator();
                    ui.add_space(8.);
                    if ui.button("Check for updates").clicked() {
                        self.backend.send(Command::Check(Some(app.id.clone())));
                    }
                    if ui.button("Configure update source").clicked() {
                        self.edit_source(app);
                    }
                    if !app.integrated() && ui.button("Create desktop entry").clicked() {
                        self.backend.send(Command::Integrate(app.id.clone()));
                    }
                    if ui.button("Open file location").clicked() {
                        self.backend.send(Command::OpenLocation(app.id.clone()));
                    }
                    for (label, url) in [
                        ("Visit official website", app.metadata.website.clone()),
                        (
                            "View release notes",
                            app.release.as_ref().and_then(|r| r.notes_url.clone()),
                        ),
                        ("Open source repository", app.metadata.repository.clone()),
                    ] {
                        if let Some(url) = url
                            && ui.button(label).clicked()
                        {
                            self.backend.send(Command::OpenUrl(url));
                        }
                    }
                    if ui.button("Roll back to previous version…").clicked() {
                        self.confirm = Some(Confirm::Rollback(app.clone()));
                    }
                    ui.add_space(12.);
                    if ui
                        .button(
                            RichText::new("Remove application…")
                                .color(Color32::from_rgb(223, 106, 102)),
                        )
                        .clicked()
                    {
                        self.confirm = Some(Confirm::Remove(app.clone()));
                    }
                });
        });
    }
    fn edit_source(&mut self, app: &AppRecord) {
        let s = app.source.clone().unwrap_or(UpdateSource {
            kind: SourceKind::GitHub,
            url: String::new(),
            verified: false,
            asset_pattern: String::new(),
            version: None,
            checksum: None,
            release_tag: None,
            signing_fingerprint: None,
        });
        self.source = Some(SourceEditor {
            id: app.id.clone(),
            release_tag: s.release_tag.unwrap_or_default(),
            fingerprint: s.signing_fingerprint.unwrap_or_default(),
            name: app.metadata.name.clone(),
            kind: s.kind,
            url: s.url,
            pattern: s.asset_pattern,
            version: s.version.unwrap_or_default(),
            checksum: s.checksum.unwrap_or_default(),
            verified: s.verified,
        });
    }
    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.label(RichText::new("Make AppVault feel at home.").weak());
        ui.add_space(20.);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(700.);
            section(ui, "Discovery & integration");
            ui.label("AppImage folder");
            ui.add_sized(
                [ui.available_width(), 36.],
                egui::TextEdit::singleline(&mut self.directory).hint_text("/home/you/Applications"),
            );
            ui.label(
                RichText::new("Only immediate files are scanned. Subfolders are always ignored.")
                    .small()
                    .weak(),
            );
            ui.checkbox(
                &mut self.config.auto_discover,
                "Discover applications automatically",
            );
            ui.checkbox(&mut self.config.monitor, "Watch the folder for changes");
            ui.checkbox(
                &mut self.config.auto_integrate,
                "Automatically create missing desktop entries",
            );
            section(ui, "Updates & downloads");
            ui.checkbox(
                &mut self.config.auto_check,
                "Check verified sources automatically",
            );
            ui.horizontal(|ui| {
                ui.label("Check every");
                ui.add(
                    egui::DragValue::new(&mut self.config.check_interval_hours)
                        .range(1..=8760)
                        .suffix(" hours"),
                );
            });
            ui.checkbox(&mut self.config.prerelease, "Include prerelease versions");
            ui.checkbox(
                &mut self.config.auto_install,
                "Automatically install updates from sources I have verified",
            );
            if self.config.auto_install {
                ui.label(
                    RichText::new(
                        "Updates keep backups and skip applications detected as running.",
                    )
                    .small()
                    .color(ACCENT),
                );
            }
            ui.horizontal(|ui| {
                ui.label("Concurrent downloads");
                ui.add(egui::DragValue::new(&mut self.config.download_concurrency).range(1..=8));
            });
            ui.horizontal(|ui| {
                ui.label("Backups to keep per application");
                ui.add(egui::DragValue::new(&mut self.config.backup_retention).range(1..=20));
            });
            section(ui, "Appearance");
            ui.horizontal(|ui| {
                ui.label("Theme");
                for (value, label) in [("system", "System"), ("dark", "Dark"), ("light", "Light")] {
                    ui.selectable_value(&mut self.config.theme, value.into(), label);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Layout");
                ui.selectable_value(&mut self.config.grid, true, "Grid");
                ui.selectable_value(&mut self.config.grid, false, "List");
            });
            ui.add(egui::Slider::new(&mut self.config.icon_size, 24. ..=96.).text("Icon size"));
            ui.checkbox(&mut self.config.animations, "Subtle interface animations");
            section(ui, "Cache");
            ui.label("Rebuild metadata and icons without touching your AppImages.");
            if ui.button("Clear metadata and icon cache").clicked() {
                self.textures.clear();
                self.requested.clear();
                self.backend.send(Command::ClearCache);
            }
            ui.add_space(24.);
            if ui
                .add(egui::Button::new(
                    RichText::new("Save settings").strong().color(ACCENT),
                ))
                .clicked()
            {
                let expanded = if self.directory == "~" {
                    crate::config::home()
                } else if let Some(rest) = self.directory.strip_prefix("~/") {
                    crate::config::home().join(rest)
                } else {
                    self.directory.clone().into()
                };
                let mut c = self.config.clone();
                c.directory = expanded;
                match c.validate() {
                    Ok(()) => {
                        self.config = c;
                        self.backend.send(Command::SaveConfig(self.config.clone()));
                        self.theme(ui.ctx());
                    }
                    Err(e) => self.toast = Some((e.to_string(), true, Instant::now())),
                }
            }
            ui.add_space(25.);
        });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut source) = self.source.take() {
            let mut open = true;
            let mut close = false;
            egui::Window::new(format!("Update source · {}",source.name)).open(&mut open).collapsible(false).resizable(false).vscroll(true).default_width(500.).show(ctx,|ui| {
                ui.label("Use a repository or download endpoint published by the application’s developer.");
                egui::ComboBox::from_id_salt("provider").selected_text(kind_label(&source.kind)).show_ui(ui,|ui| {
                    for k in [SourceKind::GitHub,SourceKind::GitLab,SourceKind::Zsync,SourceKind::Direct,SourceKind::AppStream] {let label=kind_label(&k);ui.selectable_value(&mut source.kind,k,label);}
                });
                ui.label("HTTPS URL");ui.add_sized([480.,34.],egui::TextEdit::singleline(&mut source.url).hint_text("https://github.com/owner/repository"));
                if matches!(source.kind,SourceKind::GitHub|SourceKind::GitLab|SourceKind::AppStream) {
                    ui.label("Release asset pattern (optional; * and ? supported)");ui.text_edit_singleline(&mut source.pattern);
                }
                if matches!(source.kind,SourceKind::Direct|SourceKind::Zsync) {ui.label("Available version (required for direct downloads)");ui.text_edit_singleline(&mut source.version);}
                if source.kind==SourceKind::Direct {ui.label("SHA-256 checksum (optional)");ui.text_edit_singleline(&mut source.checksum);}
                if source.kind==SourceKind::GitHub {ui.label("Release tag (optional; leave empty for newest eligible release)");ui.text_edit_singleline(&mut source.release_tag);}
                ui.label("Trusted signing key fingerprint (optional; key must be in your GPG keyring)");ui.text_edit_singleline(&mut source.fingerprint);
                ui.add_space(8.);ui.checkbox(&mut source.verified,"I have verified that this is the official update source");
                ui.label(RichText::new("Unconfirmed sources are saved but never contacted or downloaded.").small().weak());
                ui.add_space(12.);ui.horizontal(|ui| {
                    if ui.button("Save source").clicked() {
                        match crate::providers::https(source.url.trim()) {
                            Ok(_)=> {
                                self.backend.send(Command::SetSource(source.id.clone(),Some(UpdateSource{release_tag:(!source.release_tag.trim().is_empty()).then(||source.release_tag.trim().into()),signing_fingerprint:(!source.fingerprint.trim().is_empty()).then(||source.fingerprint.split_whitespace().collect::<String>()),kind:source.kind.clone(),url:source.url.trim().into(),verified:source.verified,asset_pattern:source.pattern.trim().into(),version:if source.version.trim().is_empty() {None}else {Some(source.version.trim().into())},checksum:if source.checksum.trim().is_empty() {None}else {Some(source.checksum.trim().into())}})));close=true;
                            },Err(e)=>self.toast=Some((e.to_string(),true,Instant::now())),
                        }
                    }
                    if ui.button("Remove source").clicked() {self.backend.send(Command::SetSource(source.id.clone(),None));close=true;}
                    if ui.button("Cancel").clicked() {close=true;}
                });
            });
            if open && !close {
                self.source = Some(source);
            }
        }
        if let Some(confirm) = self.confirm.take() {
            let mut open = true;
            let mut keep = true;
            let (title, app) = match &confirm {
                Confirm::Remove(a) => ("Remove application?", a),
                Confirm::Rollback(a) => ("Restore previous version?", a),
                Confirm::Executable(a) => ("Make executable and launch?", a),
            };
            egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).default_width(420.).show(ctx,|ui| {
                ui.label(RichText::new(&app.metadata.name).strong());ui.label(app.path.display().to_string());
                ui.label(match confirm {Confirm::Remove(_)=>"This deletes the AppImage and unchanged desktop entries created by AppVault. Backups and entries managed by other tools are retained.",Confirm::Rollback(_)=>"Restore the newest backup at the same path. The current file will also be backed up.",Confirm::Executable(_)=>"This adds the owner execute permission and runs the application. Only launch applications you trust."});
                ui.add_space(12.);ui.horizontal(|ui| {
                    if ui.button(match confirm {Confirm::Remove(_)=>"Delete AppImage",Confirm::Rollback(_)=>"Restore backup",Confirm::Executable(_)=>"Make executable and launch"}).clicked() {
                        self.backend.send(match &confirm {Confirm::Remove(a)=>Command::Remove(a.id.clone()),Confirm::Rollback(a)=>Command::Rollback(a.id.clone()),Confirm::Executable(a)=>Command::Launch(a.id.clone(),true)});keep=false;
                    }
                    if ui.button("Cancel").clicked() {keep=false;}
                });
            });
            if open && keep {
                self.confirm = Some(confirm);
            }
        }
        if self.show_notifications {
            egui::Window::new("Activity")
                .open(&mut self.show_notifications)
                .default_width(550.)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(400.)
                        .show(ui, |ui| {
                            if self.notifications.is_empty() {
                                ui.label("No recent activity.");
                            }
                            for (s, error) in self.notifications.iter().rev() {
                                ui.label(RichText::new(s).color(if *error {
                                    Color32::from_rgb(223, 106, 102)
                                } else {
                                    ui.visuals().text_color()
                                }));
                                ui.separator();
                            }
                        });
                });
        }
    }
}
impl eframe::App for AppVault {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.events(&ctx);
        self.theme(&ctx);
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.scanning {
                    ui.spinner();
                    ui.label("Scanning applications…");
                } else if !self.progress.is_empty() {
                    ui.spinner();
                    ui.label(format!("{} downloads active", self.progress.len()));
                } else {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3., ACCENT);
                    ui.label("Ready");
                }
                if let Some((message, error, time)) = &self.toast
                    && time.elapsed() < Duration::from_secs(if *error { 18 } else { 7 })
                {
                    ui.add(
                        egui::Label::new(
                            RichText::new(message.lines().next().unwrap_or(message))
                                .small()
                                .color(if *error {
                                    Color32::from_rgb(223, 106, 102)
                                } else {
                                    ui.visuals().text_color()
                                }),
                        )
                        .truncate(),
                    );
                    ctx.request_repaint_after(Duration::from_secs(1));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Activity").clicked() {
                        self.show_notifications = true;
                    }
                });
            });
        });
        egui::Panel::left("navigation")
            .exact_size(240.)
            .resizable(false)
            .show(ui, |ui| self.sidebar(ui));
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| self.apps.iter().find(|a| &a.id == id))
            .cloned();
        let mut details_open = selected.is_some() && self.page != Page::Settings;
        egui::Panel::right("application-details")
            .default_size(340.)
            .size_range(300. ..=440.)
            .show_collapsible(ui, &mut details_open, |ui| {
                if let Some(app) = &selected {
                    self.details(ui, app);
                }
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(28),
            )
            .show(ui, |ui| {
                if self.page == Page::Settings {
                    self.settings(ui);
                } else {
                    self.library(ui);
                }
            });
        if !details_open {
            self.selected = None;
        }
        self.dialogs(&ctx);
    }
}
fn detail(ui: &mut egui::Ui, label: &str, value: Option<&str>) {
    ui.add_space(8.);
    ui.label(RichText::new(label).small().weak());
    ui.add(
        egui::Label::new(value.filter(|s| !s.is_empty()).unwrap_or("Unknown"))
            .wrap()
            .selectable(true),
    );
}
fn section(ui: &mut egui::Ui, label: &str) {
    ui.add_space(16.);
    ui.label(RichText::new(label).size(18.).strong());
    ui.separator();
    ui.add_space(5.);
}
fn kind_label(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::GitHub => "GitHub Releases",
        SourceKind::GitLab => "GitLab Releases",
        SourceKind::Zsync => "Zsync",
        SourceKind::Direct => "Direct HTTPS download",
        SourceKind::AppStream => "AppStream release feed",
    }
}
pub fn size_label(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024. * 1024. * 1024. {
        format!("{:.1} GiB", b / (1024. * 1024. * 1024.))
    } else if b >= 1024. * 1024. {
        format!("{:.1} MiB", b / (1024. * 1024.))
    } else {
        format!("{:.0} KiB", b / 1024.)
    }
}
fn status(ui: &mut egui::Ui, app: &AppRecord) {
    let color = match app.update_state {
        UpdateState::Available | UpdateState::UpToDate => ACCENT,
        UpdateState::Failed => Color32::from_rgb(223, 106, 102),
        _ => ui.visuals().weak_text_color(),
    };
    let label = match app.update_state {
        UpdateState::NotConfigured => "No update source",
        UpdateState::NeedsConfirmation => "Confirm source",
        UpdateState::UnknownVersion => "Unknown version",
        UpdateState::Checking => "Checking…",
        _ => app.update_state.label(),
    };
    ui.label(RichText::new(label).size(10.).color(color))
        .on_hover_text(app.update_state.label());
}
fn logo(ui: &mut egui::Ui, size: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, egui::CornerRadius::same((size * 0.25) as u8), ACCENT);
    let inner = r.shrink(size * 0.25);
    p.rect_stroke(
        inner,
        3,
        Stroke::new(size * 0.055, Color32::WHITE),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [
            egui::pos2(inner.left() + size * 0.1, inner.center().y),
            egui::pos2(inner.right() - size * 0.1, inner.center().y),
        ],
        Stroke::new(size * 0.055, Color32::WHITE),
    );
}
