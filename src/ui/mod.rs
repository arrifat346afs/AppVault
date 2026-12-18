mod branding;
mod github_install;
mod store;
mod theme;

pub use branding::icon_data;

use crate::{
    config::Config,
    model::{AppRecord, AssetChoice, SourceKind, UpdateSource, UpdateState},
    tasks::{Backend, Command, Event, SelfTask},
    updater::Progress,
};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};
use theme::ButtonKind;

const ACCENT: Color32 = Color32::from_rgb(64, 184, 145);
#[derive(Clone, Copy, PartialEq)]
enum Page {
    All,
    Updates,
    Store,
    Settings,
}
impl Page {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All Applications",
            Self::Updates => "Updates Available",
            Self::Store => "AppImage Store",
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
    Remove(AppRecord, Vec<PathBuf>),
    Rollback(AppRecord),
    Executable(AppRecord),
    Download(AppRecord),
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
    choices: Vec<AssetChoice>,
}
impl SourceEditor {
    fn for_app(app: &AppRecord) -> Self {
        let s = app.source.clone().unwrap_or(UpdateSource {
            kind: SourceKind::Direct,
            url: String::new(),
            verified: false,
            asset_pattern: String::new(),
            version: None,
            checksum: None,
            release_tag: None,
            signing_fingerprint: None,
        });
        Self {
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
            choices: app.asset_choices.clone(),
        }
    }

    fn value(&self) -> anyhow::Result<UpdateSource> {
        crate::providers::https(self.url.trim())?;
        let kind = self.effective_kind();
        let checksum = self.checksum.trim();
        anyhow::ensure!(
            kind != SourceKind::Direct
                || checksum.is_empty()
                || (checksum.len() == 64 && checksum.chars().all(|c| c.is_ascii_hexdigit())),
            "SHA-256 must contain exactly 64 hexadecimal characters"
        );
        let fingerprint = self.fingerprint.split_whitespace().collect::<String>();
        anyhow::ensure!(
            fingerprint.is_empty()
                || ([40, 64].contains(&fingerprint.len())
                    && fingerprint.chars().all(|c| c.is_ascii_hexdigit())),
            "Enter the full signing key fingerprint"
        );
        Ok(UpdateSource {
            kind: kind.clone(),
            url: if kind == SourceKind::GitHub {
                crate::providers::github::repository_url(self.url.trim())?.to_string()
            } else {
                self.url.trim().into()
            },
            verified: self.verified,
            asset_pattern: self.pattern.trim().into(),
            version: (matches!(kind, SourceKind::Direct | SourceKind::Zsync)
                && !self.version.trim().is_empty())
            .then(|| self.version.trim().into()),
            checksum: (kind == SourceKind::Direct && !checksum.is_empty()).then(|| checksum.into()),
            release_tag: (kind == SourceKind::GitHub && !self.release_tag.trim().is_empty())
                .then(|| self.release_tag.trim().into()),
            signing_fingerprint: (!fingerprint.is_empty()).then_some(fingerprint),
        })
    }
    fn effective_kind(&self) -> SourceKind {
        if self.kind == SourceKind::Direct
            && crate::providers::github::repository_url(self.url.trim()).is_ok()
        {
            SourceKind::GitHub
        } else {
            self.kind.clone()
        }
    }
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
    brand_icon: egui::TextureHandle,
    requested: HashSet<String>,
    source: Option<SourceEditor>,
    confirm: Option<Confirm>,
    directory: String,
    toast: Option<(String, bool, Instant)>,
    notifications: Vec<(String, bool)>,
    show_notifications: bool,
    self_status: crate::self_manage::Status,
    self_busy: bool,
    self_dialog: Option<SelfTask>,
    self_prompt_seen: bool,
    github: github_install::GithubInstaller,
    store: store::Store,
}
impl AppVault {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config) -> anyhow::Result<Self> {
        let brand_icon = branding::texture(&cc.egui_ctx)?;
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
            brand_icon,
            requested: HashSet::new(),
            source: None,
            confirm: None,
            directory,
            toast: None,
            notifications: vec![],
            show_notifications: false,
            self_status: crate::self_manage::Status {
                runtime_image: crate::self_manage::runtime_image(),
                ..Default::default()
            },
            self_busy: false,
            self_dialog: None,
            self_prompt_seen: false,
            github: github_install::GithubInstaller::default(),
            store: store::Store::default(),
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
        ctx.all_styles_mut(|style| theme::apply(style, self.config.animations));
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.backend.rx.try_recv() {
            match e {
                Event::Catalog(result, refreshing) => {
                    self.store.loading = refreshing;
                    match result {
                        Ok(catalog) => self.store.set_catalog(*catalog, &self.apps),
                        Err(error) => {
                            self.store.error = Some(if self.store.catalog.is_some() {
                                format!(
                                    "Could not refresh the catalog. Showing cached results. {error}"
                                )
                            } else {
                                format!("Could not load the AppImage catalog: {error}")
                            });
                        }
                    }
                }
                Event::CatalogIcon(id, result) => self.store.receive_icon(ctx, id, result),
                Event::CatalogScreenshot(url, result) => {
                    self.store.receive_screenshot(ctx, url, result)
                }
                Event::GithubResult(result) => {
                    if self.github.cancelled {
                        self.github = github_install::GithubInstaller::default();
                        continue;
                    }
                    self.github.busy = false;
                    match result {
                        Ok(plan) => {
                            if self.github.automatic {
                                self.github.automatic = false;
                                self.github.busy = true;
                                self.backend.send(Command::InstallGithub(plan.clone()));
                            }
                            self.github.plan = Some(plan);
                            self.github.error = None;
                            self.github.choices.clear();
                        }
                        Err(error) => {
                            self.github.automatic = false;
                            if self.github.store_entry.is_some() {
                                self.github.open = true;
                            }
                            self.github.plan = None;
                            self.github.error = Some(error.message);
                            self.github.choices = error.choices;
                        }
                    }
                }
                Event::GithubInstalled(success) => {
                    self.github.busy = false;
                    if success {
                        let from_store = self.github.store_entry.is_some();
                        self.github = github_install::GithubInstaller::default();
                        if !from_store {
                            self.page = Page::All;
                            self.search.clear();
                        }
                    }
                }
                Event::SelfBusy(busy) => self.self_busy = busy,
                Event::SelfStatus(status) => {
                    if !self.self_prompt_seen
                        && !self.config.self_install_prompt_dismissed
                        && status.runtime_image.is_some()
                        && status.installed.is_none()
                    {
                        self.self_dialog = Some(SelfTask::Install);
                    }
                    self.self_prompt_seen = true;
                    self.self_status = *status;
                }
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
                    self.store.refresh_installed(&self.apps);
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
            .inner_margin(egui::Margin::symmetric(8, 16))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                logo(ui, &self.brand_icon, 48.);
                ui.add_space(20.);
                for (p, icon) in [
                    (Page::All, theme::NavIcon::Applications),
                    (Page::Updates, theme::NavIcon::Updates),
                ] {
                    let count = self
                        .apps
                        .iter()
                        .filter(|a| match p {
                            Page::All => true,
                            Page::Updates => a.update_state == UpdateState::Available,
                            _ => false,
                        })
                        .count();
                    let r = theme::navigation(ui, icon, p.label(), Some(count), self.page == p);
                    if r.clicked() {
                        self.page = p;
                    }
                }
                ui.add_space(8.);
                if theme::navigation(
                    ui,
                    theme::NavIcon::Store,
                    Page::Store.label(),
                    None,
                    self.page == Page::Store,
                )
                .clicked()
                {
                    self.page = Page::Store;
                    if !self.store.loading
                        && self.store.catalog.as_ref().is_none_or(|catalog| {
                            crate::updater::now().saturating_sub(catalog.fetched_at)
                                >= crate::catalog::MAX_AGE
                        })
                    {
                        self.store.loading = true;
                        self.backend.send(Command::LoadCatalog(false));
                    }
                }
                ui.add_space(24.);
                ui.separator();
                ui.add_space(8.);
                if theme::navigation(
                    ui,
                    theme::NavIcon::Settings,
                    "Settings",
                    None,
                    self.page == Page::Settings,
                )
                .clicked()
                {
                    self.page = Page::Settings;
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if self
                        .self_status
                        .installed
                        .as_ref()
                        .is_some_and(|a| a.update_state == UpdateState::Available)
                        && ui
                            .add_enabled_ui(!self.self_busy, |ui| {
                                theme::navigation(
                                    ui,
                                    theme::NavIcon::Updates,
                                    "Update AppVault",
                                    None,
                                    false,
                                )
                            })
                            .inner
                            .clicked()
                    {
                        self.self_dialog = Some(SelfTask::Update);
                    }
                });
            });
    }
    fn toolbar_actions(&mut self, ui: &mut egui::Ui) {
        if theme::action(ui, "Add from GitHub", ButtonKind::Secondary, true).clicked() {
            self.github.open = true;
        }
        if theme::action(ui, "Check for updates", ButtonKind::Primary, true).clicked() {
            self.backend.send(Command::Check(None));
        }
        if theme::action(ui, "Rescan", ButtonKind::Quiet, !self.scanning).clicked() {
            self.backend.send(Command::Scan(false));
        }
    }
    fn view_controls(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(
                egui::Button::selectable(!self.config.grid, "List")
                    .frame_when_inactive(false)
                    .min_size(Vec2::new(46., 32.)),
            )
            .clicked()
        {
            self.config.grid = false;
            self.backend.send(Command::SaveConfig(self.config.clone()));
        }
        if ui
            .add(
                egui::Button::selectable(self.config.grid, "Grid")
                    .frame_when_inactive(false)
                    .min_size(Vec2::new(46., 32.)),
            )
            .clicked()
        {
            self.config.grid = true;
            self.backend.send(Command::SaveConfig(self.config.clone()));
        }
        if theme::action(
            ui,
            if self.descending { "Desc" } else { "Asc" },
            ButtonKind::Secondary,
            true,
        )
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
                        if theme::action(ui, "Update all", ButtonKind::Primary, true).clicked() {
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
                logo(ui, &self.brand_icon, 64.);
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
        // Keep virtualized rows tall enough when an Integrate button wraps.
        let action_space = if apps.iter().any(|app| !app.integrated()) {
            42.
        } else {
            0.
        };
        let height = if self.config.grid {
            224. + (self.config.icon_size - 48.).max(0.)
        } else {
            100.
        } + action_space;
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
                                    self.card(ui, app, width, height, self.config.grid);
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
    fn card(&mut self, ui: &mut egui::Ui, app: &AppRecord, width: f32, height: f32, grid: bool) {
        let selected = self.selected.as_ref() == Some(&app.id);
        let ctx = ui.ctx().clone();
        let hover = ctx.animate_bool(
            egui::Id::unique(("card-hover", &app.id)),
            ui.rect_contains_pointer(ui.available_rect_before_wrap()),
        );
        let palette = theme::Palette::of(ui);
        let fill = palette.surface;
        let frame = egui::Frame::new()
            .fill(fill.gamma_multiply(1. + hover * 0.06))
            .stroke(Stroke::new(
                1.,
                if selected {
                    palette.accent
                } else {
                    palette.border
                },
            ))
            .corner_radius(12)
            .inner_margin(16);
        let r = frame.show(ui, |ui| {
            ui.set_width((width - 34.).max(100.));
            ui.set_min_height((height - 44.).max(62.));
            if grid {
                ui.horizontal(|ui| {
                    self.icon(ui, app, self.config.icon_size);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        theme::overflow(ui, |ui| self.context_menu(ui, app));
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
                status(ui, app);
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
                                "{}  ·  {}",
                                app.metadata.version.as_deref().unwrap_or("Unknown version"),
                                size_label(app.size),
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
        // Do not place a clickable overlay over the completed frame: it steals
        // pointer events from Launch, Add source, and the card's other buttons.
        // The application name already opens the details panel.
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
            ui.horizontal_wrapped(|ui| {
                let launch_kind = if app.update_state == UpdateState::Available {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Primary
                };
                if theme::action(ui, "Launch", launch_kind, true).clicked() {
                    self.launch(app);
                }
                if app.update_state == UpdateState::Available
                    && theme::action(ui, "Update", ButtonKind::Primary, true).clicked()
                {
                    self.backend.send(Command::Update(app.id.clone()));
                }
                if app.update_state == UpdateState::NeedsAssetSelection {
                    if theme::action(ui, "Choose file", ButtonKind::Secondary, true).clicked() {
                        self.edit_source(app);
                    }
                } else if app.source.as_ref().is_none_or(|s| !s.verified)
                    && theme::action(
                        ui,
                        if app.source.is_some() {
                            "Confirm source"
                        } else {
                            "Add source"
                        },
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                {
                    self.edit_source(app);
                }
                if !app.integrated()
                    && theme::action(ui, "Integrate", ButtonKind::Secondary, !self.scanning)
                        .on_hover_text("Add this application to your desktop application menu")
                        .clicked()
                {
                    self.backend.send(Command::Integrate(app.id.clone()));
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
            self.confirm = Some(Confirm::Remove(app.clone(), Vec::new()));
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
                        self.confirm = Some(Confirm::Remove(app.clone(), Vec::new()));
                    }
                });
        });
    }
    fn edit_source(&mut self, app: &AppRecord) {
        self.source = Some(SourceEditor::for_app(app));
    }
    fn self_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            logo(ui, &self.brand_icon, 40.);
            ui.label(
                RichText::new(format!("AppVault {}", env!("CARGO_PKG_VERSION")))
                    .size(21.)
                    .strong(),
            );
        });
        if let Some(app) = &self.self_status.installed {
            let state = if app.checked_at.is_some() {
                app.update_state.label()
            } else {
                "AppVault updates have not been checked yet"
            };
            ui.label(
                RichText::new(state).color(if app.update_state == UpdateState::UpToDate {
                    ACCENT
                } else {
                    ui.visuals().text_color()
                }),
            );
            egui::CollapsingHeader::new("Installation details").show(ui, |ui| {
                detail(ui, "Installed version", app.metadata.version.as_deref());
                detail(
                    ui,
                    "Latest version",
                    app.release.as_ref().map(|release| release.version.as_str()),
                );
                detail(
                    ui,
                    "Installed AppImage",
                    Some(app.path.to_string_lossy().as_ref()),
                );
                if let Some(entry) = app.desktop_entries.first() {
                    detail(ui, "Desktop entry", Some(entry.to_string_lossy().as_ref()));
                } else {
                    ui.label("Desktop entry is missing. Use Install / repair launcher.");
                }
            });
            if let Some(error) = &app.error {
                ui.label(RichText::new(error).color(Color32::from_rgb(223, 106, 102)));
            }
            ui.horizontal_wrapped(|ui| {
                if theme::action(
                    ui,
                    "Check AppVault updates",
                    ButtonKind::Secondary,
                    !self.self_busy,
                )
                .clicked()
                {
                    self.backend.send(Command::SelfManage(SelfTask::Check));
                }
                if theme::action(
                    ui,
                    "Update AppVault",
                    ButtonKind::Primary,
                    !self.self_busy
                        && matches!(
                            app.update_state,
                            UpdateState::Available | UpdateState::UnknownVersion
                        ),
                )
                .clicked()
                {
                    self.self_dialog = Some(SelfTask::Update);
                }
                if theme::action(
                    ui,
                    "Roll back AppVault…",
                    ButtonKind::Quiet,
                    !self.self_busy && self.self_status.can_rollback,
                )
                .clicked()
                {
                    self.self_dialog = Some(SelfTask::Rollback);
                }
            });
        } else if self.self_status.runtime_image.is_some() {
            ui.label("Install AppVault's own AppImage in your Applications folder and add it to your application menu.");
        } else {
            ui.label("This is a native binary. AppImage installation and self-updates are available when running the AppImage release.");
        }
        if self.self_status.runtime_image.is_some()
            && theme::action(
                ui,
                "Install / repair launcher…",
                ButtonKind::Secondary,
                !self.self_busy,
            )
            .clicked()
        {
            self.self_dialog = Some(SelfTask::Install);
        }
        ui.label(RichText::new("AppVault uses its built-in official release source. No URL or file rule is needed.").small().weak());
        if ui.link("AppVault releases").clicked() {
            self.backend
                .send(Command::OpenUrl(crate::self_manage::RELEASES.into()));
        }
        if self.self_busy {
            ui.spinner();
        }
        if let Some(progress) = self.progress.get(crate::self_manage::ID) {
            let fraction = progress
                .total
                .filter(|n| *n > 0)
                .map_or(0., |n| progress.downloaded as f32 / n as f32);
            ui.add(
                egui::ProgressBar::new(fraction)
                    .animate(self.config.animations)
                    .text(&progress.phase),
            );
            ui.label(format!(
                "{} downloaded · {}/s",
                size_label(progress.downloaded),
                size_label(progress.bytes_per_second as u64)
            ));
            if theme::action(ui, "Cancel AppVault download", ButtonKind::Secondary, true).clicked()
            {
                self.backend
                    .send(Command::Cancel(crate::self_manage::ID.into()));
            }
        }
        if self.self_status.restart_required {
            ui.label(RichText::new("The installed version changed. Close AppVault and reopen it from the application menu to use that version.").color(theme::Palette::of(ui).accent));
            if theme::action(ui, "Close AppVault", ButtonKind::Secondary, !self.self_busy).clicked()
            {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
    fn self_install_dialog(&mut self, ctx: &egui::Context) {
        let Some(task) = self.self_dialog else {
            return;
        };
        let (title, action) = match task {
            SelfTask::Install => ("Install AppVault?", "Install AppVault"),
            SelfTask::Update => ("Update AppVault?", "Download and update"),
            SelfTask::Rollback => ("Roll back AppVault?", "Restore previous AppVault"),
            _ => return,
        };
        let mut open = true;
        let mut confirmed = false;
        let mut dismissed = false;
        egui::Window::new(title).id(egui::Id::unique("self-management-confirmation")).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).open(&mut open).collapsible(false).resizable(false).default_width(460.).show(ctx,|ui| {
            match task {
                SelfTask::Install => {
                    ui.label(format!("Move AppVault's AppImage to {} and add its launcher with the AppVault icon.",self.config.directory.display()));
                    ui.label("AppVault will keep using this installed path for future updates. If it is already in this folder, it stays where it is.");
                    ui.label("The original is removed only after the installed file and launcher are ready. Launchers owned by another manager are left unchanged.");
                }
                SelfTask::Update => { ui.label("Download the newest compatible AppVault release from its built-in official source, verify it, keep a backup, and replace the installed AppImage at the same path."); ui.label("This window keeps running its current version. Close it and reopen AppVault from your application menu when the download finishes."); }
                SelfTask::Rollback => { ui.label("Restore AppVault's most recent backup at the same path. The current installed version is backed up too. Close and reopen AppVault afterwards."); }
                _ => {}
            }
            ui.add_space(12.);
            ui.horizontal(|ui| {
                confirmed=theme::action(ui,action,ButtonKind::Primary,!self.self_busy).clicked();
                dismissed=ui.button("Cancel").clicked();
            });
        });
        if confirmed {
            self.self_busy = true;
            self.backend.send(Command::SelfManage(task));
            self.self_dialog = None;
        } else if !open || dismissed {
            self.self_dialog = None;
            if task == SelfTask::Install {
                self.backend.send(Command::DismissSelfInstall);
            }
        }
    }
    fn settings(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.heading("Settings");
                ui.label(RichText::new("Make AppVault feel at home.").weak());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save = theme::action(ui, "Save settings", ButtonKind::Primary, true).clicked();
            });
        });
        ui.add_space(20.);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let count = if ui.available_width() >= 1000. { 2 } else { 1 };
                ui.columns(count, |columns| {
                    settings_card(
                        &mut columns[0],
                        "AppVault installation & updates",
                        "Your installed copy and official releases",
                        |ui| self.self_settings(ui),
                    );
                    settings_card(
                        &mut columns[0],
                        "Discovery & integration",
                        "Choose where your applications live",
                        |ui| {
                            ui.label("AppImage folder");
                            ui.add_sized(
                                [ui.available_width(), 36.],
                                egui::TextEdit::singleline(&mut self.directory)
                                    .hint_text("/home/you/Applications"),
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
                        },
                    );
                    let right = count - 1;
                    settings_card(
                        &mut columns[right],
                        "Updates & downloads",
                        "Control update checks, downloads, and backups",
                        |ui| {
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
                                    RichText::new("Updates keep backups and skip applications detected as running.")
                                        .small()
                                        .color(ACCENT),
                                );
                            }
                            egui::Grid::new("download-settings").show(ui, |ui| {
                                ui.label("Concurrent downloads");
                                ui.add(
                                    egui::DragValue::new(&mut self.config.download_concurrency)
                                        .range(1..=8),
                                );
                                ui.end_row();
                                ui.label("Backups to keep per application");
                                ui.add(
                                    egui::DragValue::new(&mut self.config.backup_retention)
                                        .range(1..=20),
                                );
                                ui.end_row();
                            });
                        },
                    );
                    settings_card(
                        &mut columns[right],
                        "Appearance",
                        "Personalize your workspace",
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Theme");
                                for (value, label) in
                                    [("system", "System"), ("dark", "Dark"), ("light", "Light")]
                                {
                                    ui.selectable_value(
                                        &mut self.config.theme,
                                        value.into(),
                                        label,
                                    );
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Layout");
                                ui.selectable_value(&mut self.config.grid, true, "Grid");
                                ui.selectable_value(&mut self.config.grid, false, "List");
                            });
                            ui.add(
                                egui::Slider::new(&mut self.config.icon_size, 24. ..=96.)
                                    .text("Icon size"),
                            );
                            ui.checkbox(&mut self.config.animations, "Subtle interface animations");
                        },
                    );
                    settings_card(
                        &mut columns[right],
                        "Cache",
                        "Refresh cached information when needed",
                        |ui| {
                            ui.label("Rebuild metadata and icons without touching your AppImages.");
                            if theme::action(
                                ui,
                                "Clear metadata and icon cache",
                                ButtonKind::Secondary,
                                true,
                            )
                            .clicked()
                            {
                                self.textures.clear();
                                self.requested.clear();
                                self.backend.send(Command::ClearCache);
                            }
                        },
                    );
                });
            });
        if save {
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
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        self.store_details(ctx);
        self.github_install_dialog(ctx);
        self.self_install_dialog(ctx);
        if let Some(mut source) = self.source.take() {
            let mut open = true;
            let mut close = false;
            egui::Window::new(format!("Update source · {}", source.name))
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .open(&mut open).collapsible(false).resizable(false).vscroll(true).default_width(500.).default_height(560.)
                .show(ctx, |ui| {
                    ui.label("Enter an official AppImage download URL or choose a release provider.");
                    egui::ComboBox::from_id_salt("provider").selected_text(kind_label(&source.kind)).show_ui(ui, |ui| {
                        for kind in [SourceKind::Direct,SourceKind::GitHub,SourceKind::GitLab,SourceKind::Zsync,SourceKind::AppStream] {
                            let label=kind_label(&kind);ui.selectable_value(&mut source.kind,kind,label);
                        }
                    });
                    ui.label(if source.kind==SourceKind::Direct {"AppImage download URL"}else {"Source URL"});
                    let hint=if source.kind==SourceKind::GitHub {"https://github.com/owner/repository"}else {"https://example.org/download/linux"};
                    let edited=ui.add_sized([480.,34.],egui::TextEdit::singleline(&mut source.url).hint_text(hint));
                    if edited.changed() { source.choices.clear(); }
                    if edited.changed() && source.kind==SourceKind::Direct && source.effective_kind()==SourceKind::GitHub {
                        source.kind=SourceKind::GitHub;source.version.clear();source.checksum.clear();
                    }
                    if source.kind==SourceKind::GitHub {
                        ui.label(RichText::new("Save this repository once. AppVault automatically selects the matching AppImage and follows future releases. No file pattern is needed.").small().color(ACCENT));
                    }
                    if source.kind==SourceKind::Direct {
                        ui.label(RichText::new("Paste an AppImage download link, or a GitHub repository / Releases link to follow future versions automatically.").small().weak());
                    }
                    if matches!(source.kind,SourceKind::GitHub|SourceKind::GitLab|SourceKind::AppStream)
                        && !source.choices.is_empty() {
                        ui.label("Choose the release file to follow");
                        ui.label(RichText::new("These variants could not be distinguished automatically. Select one file; AppVault remembers the choice for future releases. No pattern is needed.").small().weak());
                        for choice in &source.choices {
                            ui.radio_value(&mut source.pattern, choice.pattern.clone(), &choice.name);
                        }
                    }
                    if matches!(source.kind,SourceKind::Direct|SourceKind::Zsync) {
                        ui.label("Available version (optional)");ui.text_edit_singleline(&mut source.version);
                        ui.label(RichText::new("Without comparable versions, use Download manually. Automatic updates stay disabled for this application.").small().weak());
                    }
                    if source.kind==SourceKind::Direct {ui.label("SHA-256 checksum (optional)");ui.text_edit_singleline(&mut source.checksum);}
                    egui::CollapsingHeader::new("Advanced options").show(ui,|ui| {
                        if matches!(source.kind,SourceKind::GitHub|SourceKind::GitLab|SourceKind::AppStream) {
                            ui.label("Custom release file rule (optional override)");
                            ui.text_edit_singleline(&mut source.pattern);
                            ui.label(RichText::new("Leave empty for automatic matching. Existing custom rules remain supported.").small().weak());
                            if !source.pattern.is_empty() && ui.button("Use automatic matching").clicked() { source.pattern.clear(); }
                        }
                        if source.kind==SourceKind::GitHub {ui.label("Release tag (optional)");ui.text_edit_singleline(&mut source.release_tag);}
                        ui.label("Trusted signing key fingerprint (optional; key must be in your GPG keyring)");ui.text_edit_singleline(&mut source.fingerprint);
                    });
                    ui.checkbox(&mut source.verified,"I have verified that this is the official update source");
                    ui.label(RichText::new("Sources are remembered locally. Unconfirmed sources are never contacted.").small().weak());
                    let mut save=false;let mut download=false;
                    ui.horizontal_wrapped(|ui| {
                        save=theme::action(ui,"Save source",ButtonKind::Secondary,true).clicked();
                        download=theme::action(ui,"Save and download…",ButtonKind::Primary,source.verified).clicked();
                        if ui.button("Remove source").clicked() {self.backend.send(Command::SetSource(source.id.clone(),None));close=true;}
                        if ui.button("Cancel").clicked() {close=true;}
                    });
                    if save || download {
                        match source.value() {
                            Ok(value)=> {
                                self.backend.send(Command::SetSource(source.id.clone(),Some(value.clone())));
                                if download && let Some(app)=self.apps.iter().find(|a|a.id==source.id) {
                                    let mut app=app.clone();app.source=Some(value);self.confirm=Some(Confirm::Download(app));
                                }
                                close=true;
                            },
                            Err(error)=>{ui.colored_label(Color32::from_rgb(223,106,102),error.to_string());self.toast=Some((error.to_string(),true,Instant::now()));}
                        }
                    }
                });
            if open && !close {
                self.source = Some(source);
            }
        }
        if let Some(mut confirm) = self.confirm.take() {
            let mut open = true;
            let mut keep = true;
            let title = match &confirm {
                Confirm::Remove(..) => "Remove application?",
                Confirm::Rollback(_) => "Restore previous version?",
                Confirm::Executable(_) => "Make executable and launch?",
                Confirm::Download(_) => "Download and replace application?",
            };
            egui::Window::new(title).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).open(&mut open).collapsible(false).resizable(false).default_width(420.).show(ctx,|ui| {
                let app = match &confirm {
                    Confirm::Remove(a, _) | Confirm::Rollback(a) | Confirm::Executable(a) | Confirm::Download(a) => a,
                };
                ui.label(RichText::new(&app.metadata.name).strong());ui.label(app.path.display().to_string());
                if let Confirm::Download(a)=&confirm {
                    if let Some(source)=&a.source {ui.label(format!("Source: {}",source.url));}
                    ui.label("Version comparison may be unavailable. This downloads the selected source, validates the AppImage and architecture, keeps a backup, and replaces this file at the same path.");
                }
                ui.label(match &confirm {Confirm::Download(_)=>"The downloaded application will not be launched automatically.",Confirm::Remove(..)=>"This deletes the AppImage and unchanged desktop entries created by AppVault. Backups are kept.",Confirm::Rollback(_)=>"Restore the newest backup at the same path. The current file will also be backed up.",Confirm::Executable(_)=>"This adds the owner execute permission and runs the application. Only launch applications you trust."});
                if let Confirm::Remove(app, selected) = &mut confirm {
                    let external: Vec<_> = app.desktop_entries.iter()
                        .filter(|p| !app.managed_desktop_entries.contains(p)).collect();
                    if !app.managed_desktop_entries.is_empty() {
                        ui.add_space(8.);
                        ui.label(RichText::new("AppVault desktop entries will also be removed:").small());
                        for entry in &app.managed_desktop_entries {
                            ui.label(RichText::new(entry.display().to_string()).small().weak());
                        }
                    }
                    if !external.is_empty() {
                        ui.add_space(8.);
                        ui.label("Also remove these related desktop entries?");
                        ui.label(RichText::new("Created by another tool or changed outside AppVault. Select each entry you want to delete.").small().weak());
                        egui::ScrollArea::vertical().id_salt("remove-desktop-entries").max_height(180.).show(ui, |ui| {
                            for entry in external {
                                let mut checked = selected.contains(entry);
                                if ui.checkbox(&mut checked, entry.display().to_string()).changed() {
                                    if checked { selected.push(entry.clone()); }
                                    else { selected.retain(|p| p != entry); }
                                }
                            }
                        });
                    }
                }
                ui.add_space(12.);ui.horizontal(|ui| {
                    if ui.button(match &confirm {Confirm::Download(_)=>"Download and replace",Confirm::Remove(..)=>"Remove application and selected entries",Confirm::Rollback(_)=>"Restore backup",Confirm::Executable(_)=>"Make executable and launch"}).clicked() {
                        self.backend.send(match &confirm {Confirm::Download(a)=>Command::Download(a.id.clone(),a.source.clone().expect("Download confirmation requires a verified source")),Confirm::Remove(a, entries)=>Command::Remove(a.id.clone(),entries.clone()),Confirm::Rollback(a)=>Command::Rollback(a.id.clone()),Confirm::Executable(a)=>Command::Launch(a.id.clone(),true)});keep=false;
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
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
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
        let palette = theme::Palette::of(ui);
        egui::Panel::left("navigation")
            .frame(egui::Frame::new().fill(palette.sidebar).inner_margin(8))
            .exact_size(80.)
            .resizable(false)
            .show(ui, |ui| self.sidebar(ui));
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| self.apps.iter().find(|a| &a.id == id))
            .cloned();
        let mut details_open = selected.is_some() && matches!(self.page, Page::All | Page::Updates);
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
            .show(ui, |ui| match self.page {
                Page::Settings => self.settings(ui),
                Page::Store => self.store_page(ui),
                _ => self.library(ui),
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
fn settings_card(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    contents: impl FnOnce(&mut egui::Ui),
) {
    let palette = theme::Palette::of(ui);
    let frame = egui::Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1., palette.border))
        .corner_radius(12)
        .inner_margin(20);
    let width = (ui.available_width() - frame.total_margin().sum().x).max(0.);
    frame.show(ui, |ui| {
        ui.set_width(width);
        ui.label(RichText::new(title).size(18.).strong());
        ui.label(RichText::new(subtitle).small().weak());
        ui.add_space(8.);
        contents(ui);
    });
    ui.add_space(10.);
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
    // Recognize legacy saved errors too, so users immediately see why an old
    // generic failure happened before its next check refreshes the record.
    let limited = app.update_state == UpdateState::RateLimited
        || app
            .error
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("rate limit"));
    let color = if limited {
        Color32::from_rgb(222, 171, 75)
    } else {
        match app.update_state {
            UpdateState::Available | UpdateState::UpToDate => ACCENT,
            UpdateState::Failed => Color32::from_rgb(223, 106, 102),
            _ => ui.visuals().weak_text_color(),
        }
    };
    let label = if limited {
        if app
            .source
            .as_ref()
            .is_some_and(|s| s.kind == SourceKind::GitHub)
        {
            "GitHub rate limited"
        } else {
            "Rate limited"
        }
    } else {
        match app.update_state {
            UpdateState::NotConfigured => "Unknown source",
            UpdateState::NeedsConfirmation => "Source unconfirmed",
            UpdateState::UnknownVersion => version_status(app).0,
            UpdateState::Checking => "Checking…",
            UpdateState::NeedsAssetSelection => "Choose release file",
            _ => app.update_state.label(),
        }
    };
    ui.label(RichText::new(label).size(10.).color(color))
        .on_hover_text(
            app.error
                .as_deref()
                .unwrap_or_else(|| match app.update_state {
                    UpdateState::NotConfigured => {
                        "Add a download URL or release repository using Add source on this card."
                    }
                    UpdateState::NeedsConfirmation => {
                        "Review the detected update source using Confirm source on this card."
                    }
                    UpdateState::UnknownVersion => version_status(app).1,
                    _ => app.update_state.label(),
                }),
        );
}
fn version_status(app: &AppRecord) -> (&'static str, &'static str) {
    if app
        .metadata
        .version
        .as_deref()
        .is_none_or(|v| v.trim().is_empty())
    {
        (
            "Installed version unknown",
            "The installed AppImage has no readable version in its metadata or filename.",
        )
    } else if app
        .release
        .as_ref()
        .is_none_or(|r| r.version.trim().is_empty())
    {
        (
            "Latest version unknown",
            "The installed version is known, but this update source has not exposed a latest version. Use Configure update source for a manual download.",
        )
    } else {
        (
            "Cannot compare versions",
            "Installed and latest versions are available, but their version formats cannot be compared safely.",
        )
    }
}
fn logo(ui: &mut egui::Ui, texture: &egui::TextureHandle, size: f32) {
    ui.add(
        egui::Image::new(texture)
            .fit_to_exact_size(Vec2::splat(size))
            .alt_text("AppVault"),
    )
    .on_hover_text("AppVault");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_cards_fit_their_column_and_keep_controls_inside() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                for width in [450., 700.] {
                    ui.scope(|ui| {
                        ui.set_width(width);
                        let left = ui.cursor().left();
                        settings_card(ui, "Discovery & integration", "Application folder", |ui| {
                            let mut path = "/home/you/Applications".to_owned();
                            let input = ui.add_sized(
                                [ui.available_width(), 36.],
                                egui::TextEdit::singleline(&mut path),
                            );
                            assert!(input.rect.left() > left);
                            assert!(input.rect.right() < left + width);
                        });
                        assert!((ui.min_rect().width() - width).abs() < 1.);
                    });
                }
            });
        });
        output.drop_without_applying_deltas();
    }
    #[test]
    fn version_status_distinguishes_installed_and_upstream_versions() {
        let mut app = AppRecord::default();
        assert_eq!(version_status(&app).0, "Installed version unknown");
        app.metadata.version = Some("0.4.31+1".into());
        assert_eq!(version_status(&app).0, "Latest version unknown");
        app.release = Some(crate::model::Release {
            version: "rolling".into(),
            ..Default::default()
        });
        assert_eq!(version_status(&app).0, "Cannot compare versions");
    }
    #[test]
    fn source_editor_starts_with_a_download_url_and_optional_version() {
        let mut editor = SourceEditor::for_app(&AppRecord::default());
        assert_eq!(editor.kind, SourceKind::Direct);
        editor.url = "https://example.org/download?linux=1".into();
        editor.verified = true;
        let saved = editor.value().unwrap();
        assert_eq!(saved.version, None);
        assert!(saved.verified);
        editor.checksum = "not-a-sha256".into();
        assert!(editor.value().is_err());
        editor.checksum.clear();
        editor.url = "http://example.org/download".into();
        assert!(editor.value().is_err());
    }
    #[test]
    fn editing_a_source_preserves_provider_and_saved_values() {
        let source = UpdateSource {
            kind: SourceKind::GitHub,
            url: "https://github.com/owner/repo".into(),
            verified: true,
            asset_pattern: "*-x86_64.AppImage".into(),
            version: None,
            checksum: None,
            release_tag: Some("v2.0".into()),
            signing_fingerprint: None,
        };
        let app = AppRecord {
            source: Some(source.clone()),
            ..Default::default()
        };
        assert_eq!(SourceEditor::for_app(&app).value().unwrap(), source);
    }
}

#[cfg(test)]
mod dynamic_source_tests {
    use super::*;
    #[test]
    fn pasted_repository_link_becomes_a_dynamic_github_source() {
        let mut editor = SourceEditor::for_app(&AppRecord::default());
        editor.url = "https://github.com/jub0t/Concat/releases/latest".into();
        editor.version = "0.2.14".into();
        let source = editor.value().unwrap();
        assert_eq!(source.kind, SourceKind::GitHub);
        assert_eq!(source.url, "https://github.com/jub0t/Concat");
        assert!(source.version.is_none());
        assert!(source.release_tag.is_none());
        editor.url =
            "https://github.com/jub0t/Concat/releases/download/v0.2.14/Concat.AppImage".into();
        assert_eq!(editor.value().unwrap().kind, SourceKind::Direct);
    }
}
