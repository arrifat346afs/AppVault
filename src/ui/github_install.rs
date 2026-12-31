use super::*;
use crate::{installer::InstallPlan, tasks::GithubError, updater::ProgressStage};

#[derive(Default)]
enum View {
    #[default]
    Closed,
    RepositoryInput,
    Searching,
    ReleaseFound,
    Downloading(Progress, Instant),
    Validating(u64),
    Integrating(u64),
    Success {
        id: String,
        warnings: Vec<String>,
    },
    Error {
        summary: &'static str,
        details: String,
    },
}

#[derive(Default)]
pub(super) struct GithubInstaller {
    view: View,
    plan: Option<Box<InstallPlan>>,
    choices: Vec<AssetChoice>,
    store_name: Option<String>,
    store_id: Option<String>,
    automatic: bool,
    cancelling: bool,
    source: Option<UpdateSource>,
    url: String,
    pattern: String,
}

impl GithubInstaller {
    pub(super) fn for_store(entry: &crate::catalog::Entry) -> Option<Self> {
        let source = entry.source.clone()?;
        Some(Self {
            view: View::Searching,
            store_name: Some(entry.name.clone()),
            store_id: Some(entry.id.clone()),
            automatic: true,
            url: source.url.clone(),
            pattern: source.asset_pattern.clone(),
            source: Some(source),
            ..Default::default()
        })
    }

    pub(super) fn is_open(&self) -> bool {
        !matches!(self.view, View::Closed)
    }

    pub(super) fn open(&mut self) {
        self.view = View::RepositoryInput;
    }

    pub(super) fn value(&self) -> anyhow::Result<UpdateSource> {
        let mut source = self.source.clone().unwrap_or(UpdateSource {
            kind: SourceKind::GitHub,
            url: String::new(),
            verified: true,
            asset_pattern: String::new(),
            version: None,
            checksum: None,
            release_tag: None,
            signing_fingerprint: None,
        });
        source.url = self.url.trim().into();
        source.asset_pattern = self.pattern.clone();
        source.verified = true;
        crate::installer::normalize_source(source)
    }

    fn find(&mut self, backend: &Backend, source: UpdateSource) {
        self.plan = None;
        self.view = View::Searching;
        backend.send(Command::FindSource(source, self.store_name.clone()));
    }

    fn install(&mut self, backend: &Backend) {
        let Some(plan) = &self.plan else { return };
        self.view = View::Downloading(
            Progress {
                total: plan.release.size,
                phase: "Preparing download…".into(),
                ..Default::default()
            },
            Instant::now(),
        );
        backend.send(Command::InstallGithub(plan.clone()));
    }

    pub(super) fn found(
        &mut self,
        backend: &Backend,
        result: Result<Box<InstallPlan>, GithubError>,
    ) {
        if self.cancelling {
            *self = Self::default();
            return;
        }
        let automatic = std::mem::take(&mut self.automatic);
        match result {
            Ok(plan) => {
                self.plan = Some(plan);
                self.choices.clear();
                self.view = View::ReleaseFound;
                if automatic {
                    self.install(backend);
                }
            }
            Err(error) => {
                self.plan = None;
                self.choices = error.choices;
                if !self.choices.is_empty()
                    && !self
                        .choices
                        .iter()
                        .any(|choice| choice.pattern == self.pattern)
                {
                    self.pattern.clear();
                }
                self.view = View::Error {
                    summary: if self.choices.is_empty() {
                        "AppVault couldn’t find an installable release."
                    } else {
                        "Choose the AppImage you want to install."
                    },
                    details: error.message,
                };
            }
        }
    }

    pub(super) fn installed(&mut self, result: Result<(String, Vec<String>), String>) {
        let cancelling = std::mem::take(&mut self.cancelling);
        self.view = match result {
            Ok((id, warnings)) => View::Success { id, warnings },
            Err(details)
                if cancelling
                    && matches!(
                        details.as_str(),
                        "Download cancelled" | "Installation cancelled"
                    ) =>
            {
                View::ReleaseFound
            }
            Err(details) => View::Error {
                summary: match self.view {
                    View::Validating(_) => "The AppImage couldn’t be validated.",
                    View::Integrating(_) => "The AppImage couldn’t be saved.",
                    _ => "The AppImage couldn’t be downloaded.",
                },
                details,
            },
        };
    }

    pub(super) fn progress(&mut self, progress: Progress) {
        self.view = match progress.stage {
            ProgressStage::Queued | ProgressStage::Downloading => {
                View::Downloading(progress, Instant::now())
            }
            ProgressStage::Validating => View::Validating(progress.downloaded),
            ProgressStage::Integrating => View::Integrating(progress.downloaded),
        };
    }

    fn can_dismiss(&self) -> bool {
        !self.cancelling && !matches!(self.view, View::Integrating(_))
    }

    fn dismiss(&mut self, backend: &Backend) {
        if !self.can_dismiss() {
            return;
        }
        if matches!(
            self.view,
            View::Searching | View::Downloading(..) | View::Validating(_)
        ) {
            self.cancelling = true;
            backend.send(Command::Cancel(crate::installer::ID.into()));
        } else {
            *self = Self::default();
        }
    }

    fn name<'a>(&'a self, plan: &'a InstallPlan) -> &'a str {
        self.store_name.as_deref().unwrap_or_else(|| {
            plan.source
                .url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("AppImage")
        })
    }

    fn title(&self) -> &'static str {
        match self.view {
            View::Downloading(..) | View::Validating(_) | View::Integrating(_) => {
                "Installing Application"
            }
            View::Success { .. } => "Installation Complete",
            View::Error { .. } => "Installation Needs Attention",
            _ if self.store_name.is_some() => "Install AppImage",
            _ => "Add from GitHub",
        }
    }
}

#[derive(Default)]
enum Action {
    #[default]
    None,
    Dismiss,
    Find(UpdateSource),
    Install,
    Back,
    Launch,
}

impl AppVault {
    pub(super) fn github_install_dialog(&mut self, ctx: &egui::Context) {
        if !self.github.is_open() {
            return;
        }
        let mut editor = std::mem::take(&mut self.github);
        let viewport = ctx.content_rect().size();
        let mut action = Action::None;
        let modal = theme::modal(ctx, "github-install", 600., |ui| {
            let header_top = ui.cursor().top();
            if theme::dialog_header(ui, editor.title(), None, editor.can_dismiss()) {
                action = Action::Dismiss;
            }
            let header_height = ui.cursor().top() - header_top;
            let footer_height = ui.spacing().interact_size.y + 8.;
            let body_height = (viewport.y - 44. - header_height - footer_height - 10.).max(24.);
            egui::ScrollArea::vertical()
                .id_salt(editor.title())
                .max_height(body_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width());
                    match &editor.view {
                        View::RepositoryInput | View::ReleaseFound => {
                            self.repository_body(ui, &mut editor, &mut action)
                        }
                        View::Searching => {
                            ui.vertical_centered(|ui| {
                                ui.add_space(12.);
                                ui.label(
                                    RichText::new(if editor.cancelling {
                                        "Cancelling search…"
                                    } else {
                                        "Finding a compatible AppImage…"
                                    })
                                    .strong(),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(&editor.url).weak()).truncate(),
                                )
                                .on_hover_text(&editor.url);
                                theme::progress_bar(ui, None, self.config.animations);
                                ui.add_space(12.);
                            });
                        }
                        View::Downloading(..) | View::Validating(_) | View::Integrating(_) => {
                            self.installation_body(ui, &editor)
                        }
                        View::Success { id, warnings } => {
                            let app = self.apps.iter().find(|app| &app.id == id);
                            let plan = editor.plan.as_deref().expect("installed release");
                            ui.vertical_centered(|ui| {
                                ui.add_space(12.);
                                if let Some(texture) = self.textures.get(id) {
                                    ui.add(
                                        egui::Image::new(texture)
                                            .fit_to_exact_size(Vec2::splat(62.)),
                                    );
                                } else {
                                    if let Some(path) =
                                        app.and_then(|app| app.metadata.icon.as_ref())
                                        && self.requested.insert(id.clone())
                                    {
                                        self.backend
                                            .send(Command::LoadIcon(id.clone(), path.clone()));
                                    }
                                    release_icon(ui, &self.store, &editor, 62.);
                                }
                                let name = app.map_or_else(
                                    || editor.name(plan),
                                    |app| app.metadata.name.as_str(),
                                );
                                ui.heading(name);
                                let version = app
                                    .and_then(|app| app.metadata.version.as_deref())
                                    .unwrap_or(&plan.release.version);
                                ui.label(RichText::new(release_version(version)).weak());
                                ui.label(if app.is_some_and(AppRecord::integrated) {
                                    "Installed and added to your application menu."
                                } else {
                                    "AppImage installed."
                                });
                                ui.add_space(12.);
                            });
                            if !warnings.is_empty() {
                                theme::technical_details(ui, "Installation warnings", |ui| {
                                    for warning in warnings {
                                        ui.add(egui::Label::new(warning).wrap().selectable(true));
                                    }
                                });
                            }
                        }
                        View::Error { summary, details } => {
                            choices(ui, &editor.choices, &mut editor.pattern);
                            theme::status_banner(ui, summary, true);
                            theme::technical_details(ui, "Error Details", |ui| {
                                ui.add(egui::Label::new(details).wrap().selectable(true));
                                if let Ok(source) = editor.value()
                                    && source.kind == SourceKind::GitHub
                                    && theme::action(
                                        ui,
                                        "Open GitHub Releases",
                                        ButtonKind::Quiet,
                                        true,
                                    )
                                    .clicked()
                                {
                                    self.backend.send(Command::OpenUrl(format!(
                                        "{}/releases",
                                        source.url.trim_end_matches('/')
                                    )));
                                }
                            });
                        }
                        View::Closed => {}
                    }
                });
            theme::dialog_footer(ui, |ui| {
                let mut button = |label, kind, enabled, next| {
                    if theme::action(ui, label, kind, enabled).clicked() {
                        action = next;
                    }
                };
                match &editor.view {
                    View::Success { id, .. } => {
                        button(
                            "Launch Application",
                            ButtonKind::Primary,
                            !self.scanning && self.apps.iter().any(|app| &app.id == id),
                            Action::Launch,
                        );
                        button("Done", ButtonKind::Secondary, true, Action::Dismiss);
                    }
                    View::Error { .. } => {
                        let source = editor.value().ok();
                        let retry = if editor.plan.is_some() {
                            Action::Install
                        } else {
                            source.map_or(Action::None, Action::Find)
                        };
                        let enabled = !matches!(retry, Action::None)
                            && (editor.choices.is_empty() || !editor.pattern.is_empty());
                        button("Retry", ButtonKind::Primary, enabled, retry);
                        button("Back", ButtonKind::Secondary, true, Action::Back);
                    }
                    View::ReleaseFound => {
                        button(
                            "Install & Integrate",
                            ButtonKind::Primary,
                            true,
                            Action::Install,
                        );
                        button("Cancel", ButtonKind::Secondary, true, Action::Dismiss);
                    }
                    View::Downloading(..) | View::Validating(_) | View::Integrating(_) => {
                        button(
                            "Cancel Installation",
                            ButtonKind::Secondary,
                            editor.can_dismiss(),
                            Action::Dismiss,
                        );
                    }
                    _ => button(
                        "Cancel",
                        ButtonKind::Secondary,
                        editor.can_dismiss(),
                        Action::Dismiss,
                    ),
                }
            });
        });
        if modal.is_top_modal
            && !modal.any_popup_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            action = Action::Dismiss;
        }
        match action {
            Action::None => {}
            Action::Dismiss => editor.dismiss(&self.backend),
            Action::Find(source) => editor.find(&self.backend, source),
            Action::Install => editor.install(&self.backend),
            Action::Back => {
                editor.view = if editor.plan.is_some() {
                    View::ReleaseFound
                } else {
                    View::RepositoryInput
                }
            }
            Action::Launch => {
                if let View::Success { id, .. } = &editor.view {
                    self.backend.send(Command::Launch(id.clone(), false));
                }
                editor.dismiss(&self.backend);
            }
        }
        self.github = editor;
    }

    fn repository_body(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut GithubInstaller,
        action: &mut Action,
    ) {
        ui.label(
            RichText::new(if editor.store_name.is_some() {
                "Download source"
            } else {
                "Repository URL"
            })
            .strong(),
        );
        ui.horizontal(|ui| {
            let response = ui.add_sized(
                [(ui.available_width() - 70.).max(1.), 32.],
                egui::TextEdit::singleline(&mut editor.url)
                    .hint_text("https://github.com/owner/repository")
                    .clip_text(true),
            );
            if response.changed() {
                editor.plan = None;
                editor.choices.clear();
                editor.pattern.clear();
                editor.view = View::RepositoryInput;
            }
            let source = editor.value().ok();
            let enabled =
                source.is_some() && (editor.choices.is_empty() || !editor.pattern.is_empty());
            let clicked = theme::action(ui, "Find", ButtonKind::Secondary, enabled).clicked();
            if enabled
                && (clicked
                    || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                && let Some(source) = source
            {
                *action = Action::Find(source);
            }
        });
        let directory = self
            .config
            .directory
            .strip_prefix(crate::config::home())
            .map_or_else(
                |_| self.config.directory.display().to_string(),
                |path| PathBuf::from("~").join(path).display().to_string(),
            );
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 28.),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let channel = if self.config.prerelease {
                    "Stable + prerelease"
                } else {
                    "Stable"
                };
                egui::Frame::new()
                    .fill(theme::Palette::of(ui).control)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(9, 5))
                    .show(ui, |ui| ui.label(channel))
                    .response
                    .on_hover_text("Release channel · configured in Settings");
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&directory).weak()).truncate())
                        .on_hover_text(format!(
                            "Install folder: {}",
                            self.config.directory.display()
                        ));
                });
            },
        );
        choices(ui, &editor.choices, &mut editor.pattern);
        if let Some(plan) = &editor.plan {
            ui.separator();
            ui.label(RichText::new("Available release").strong());
            theme::information_card(ui, |ui| {
                ui.horizontal(|ui| {
                    release_icon(ui, &self.store, editor, 42.);
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(RichText::new(editor.name(plan)).size(18.).strong())
                                .truncate(),
                        )
                        .on_hover_text(editor.name(plan));
                        ui.label(
                            RichText::new(format!(
                                "{} · AppImage · {}",
                                release_version(&plan.release.version),
                                plan.architecture
                            ))
                            .weak(),
                        );
                    });
                });
                if let Some(size) = plan.release.size {
                    ui.label(
                        RichText::new(format!("Download size: {}", size_label(size)))
                            .small()
                            .weak(),
                    );
                }
            });
            theme::technical_details(ui, "Release Details", |ui| {
                detail(ui, "Filename", Some(&plan.release.asset_name));
                if let Ok(path) = plan.path() {
                    let path = theme::display_path(&path);
                    detail(ui, "Destination", Some(&path));
                }
                detail(ui, "Download source", Some(&plan.release.url));
                if let Some(checksum) = &plan.release.checksum {
                    detail(ui, "Published checksum", Some(checksum));
                }
            });
            ui.label(
                RichText::new("Install only from a publisher you trust.")
                    .small()
                    .weak(),
            );
        } else if !editor.url.trim().is_empty() && editor.value().is_err() {
            ui.label(
                RichText::new("Enter a valid HTTPS URL for this provider.")
                    .small()
                    .weak(),
            );
        }
    }

    fn installation_body(&self, ui: &mut egui::Ui, editor: &GithubInstaller) {
        let plan = editor.plan.as_deref().expect("installation release");
        ui.vertical_centered(|ui| {
            ui.add_space(10.);
            release_icon(ui, &self.store, editor, 62.);
            ui.heading(editor.name(plan));
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    release_version(&plan.release.version),
                    plan.architecture
                ))
                .weak(),
            );
            ui.add_space(10.);
        });
        let (stage, operation, fraction, downloaded) = match &editor.view {
            View::Downloading(p, _) => (
                0,
                if p.phase == "Downloading" {
                    "Downloading AppImage"
                } else {
                    &p.phase
                },
                p.total
                    .or(plan.release.size)
                    .filter(|&n| n > 0)
                    .map(|n| p.downloaded as f32 / n as f32),
                p.downloaded,
            ),
            View::Validating(bytes) => (1, "Validating downloaded file", Some(1.), *bytes),
            View::Integrating(bytes) => (2, "Integrating with desktop", Some(1.), *bytes),
            _ => return,
        };
        ui.label(
            RichText::new(if editor.cancelling && stage < 2 {
                "Cancelling installation…"
            } else {
                operation
            })
            .strong(),
        );
        theme::progress_bar(ui, fraction, self.config.animations);
        let mut stats = format!("{} downloaded", size_label(downloaded));
        if let View::Downloading(p, updated) = &editor.view
            && p.bytes_per_second.is_finite()
            && p.bytes_per_second > 0.
            && !editor.cancelling
        {
            let fresh_for = Duration::from_secs(3);
            if updated.elapsed() < fresh_for {
                ui.ctx()
                    .request_repaint_after(fresh_for.saturating_sub(updated.elapsed()));
                stats.push_str(&format!(" · {}/s", size_label(p.bytes_per_second as u64)));
                if let Some(total) = p.total.or(plan.release.size)
                    && let Some(eta) = estimate(total, downloaded, p.bytes_per_second)
                {
                    stats.push_str(&format!(" · ~{eta} remaining"));
                }
            }
        }
        ui.label(RichText::new(stats).small().weak());
        theme::information_card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            for (i, label) in [
                "Download AppImage",
                "Validate downloaded file",
                "Integrate with desktop",
                "Complete installation",
            ]
            .into_iter()
            .enumerate()
            {
                let palette = theme::Palette::of(ui);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if i < stage {
                            "✓"
                        } else if i == stage {
                            "●"
                        } else {
                            "○"
                        })
                        .color(if i <= stage {
                            palette.accent
                        } else {
                            palette.muted
                        }),
                    );
                    ui.label(if i == stage {
                        RichText::new(label).strong()
                    } else {
                        RichText::new(label).weak()
                    });
                });
            }
        });
    }
}

fn release_icon(ui: &mut egui::Ui, store: &store::Store, editor: &GithubInstaller, size: f32) {
    if let Some(texture) = editor
        .store_id
        .as_deref()
        .and_then(|id| store.cached_icon(id))
    {
        ui.add(egui::Image::new(texture).fit_to_exact_size(Vec2::splat(size)));
    } else {
        glyph(ui, size, false);
    }
}

fn choices(ui: &mut egui::Ui, choices: &[AssetChoice], pattern: &mut String) {
    for choice in choices {
        if ui.radio(pattern == &choice.pattern, &choice.name).clicked() {
            pattern.clone_from(&choice.pattern);
        }
    }
}

fn release_version(version: &str) -> &str {
    if version.is_empty() {
        "Version unknown"
    } else {
        version
    }
}

fn estimate(total: u64, downloaded: u64, rate: f64) -> Option<String> {
    let seconds = total.checked_sub(downloaded)? as f64 / rate;
    if downloaded as f64 / rate < 2. || !(1. ..=86_400.).contains(&seconds) {
        return None;
    }
    Some(if seconds < 60. {
        format!("{} s", seconds.ceil())
    } else {
        format!("{} min", (seconds / 60.).ceil())
    })
}

fn glyph(ui: &mut egui::Ui, size: f32, github: bool) {
    let palette = theme::Palette::of(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        if github { 8 } else { 12 },
        if github {
            palette.control
        } else {
            palette.selection
        },
    );
    let p = |x, y| rect.center() + Vec2::new(x, y) * (size / if github { 32. } else { 52. });
    let stroke = Stroke::new(1.6, if github { palette.text } else { palette.accent });
    if github {
        painter.add(egui::Shape::line(
            vec![
                p(-3., 9.),
                p(-3., 5.),
                p(-7., 3.),
                p(-9., 0.),
                p(-8., -4.),
                p(-8., -9.),
                p(-3., -7.),
                p(3., -7.),
                p(8., -9.),
                p(8., -4.),
                p(9., 0.),
                p(7., 3.),
                p(3., 5.),
                p(3., 9.),
            ],
            stroke,
        ));
        painter.add(egui::Shape::line(
            vec![p(-3., 7.), p(-7., 7.), p(-9., 4.), p(-11., 4.)],
            stroke,
        ));
    } else {
        painter.add(egui::Shape::closed_line(
            vec![
                p(0., -11.),
                p(10., -5.),
                p(10., 5.),
                p(0., 11.),
                p(-10., 5.),
                p(-10., -5.),
            ],
            stroke,
        ));
        painter.add(egui::Shape::line(
            vec![p(-10., -5.), p(0., 1.), p(10., -5.)],
            stroke,
        ));
        painter.line_segment([p(0., 1.), p(0., 11.)], stroke);
    }
}
