use super::*;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Store {
    pub catalog: Option<Arc<crate::catalog::Catalog>>,
    pub loading: bool,
    pub error: Option<String>,
    search: String,
    category: String,
    categories: Vec<String>,
    filtered: Vec<usize>,
    filter_key: (String, String),
    installed: HashSet<String>,
    icons: HashMap<String, (egui::TextureHandle, u64)>,
    requested: HashSet<String>,
    pending: HashSet<String>,
    failures: HashMap<String, IconFailure>,
}
struct IconFailure {
    attempts: u8,
    retry_at: Instant,
}
impl Store {
    pub(super) fn set_catalog(&mut self, catalog: crate::catalog::Catalog, apps: &[AppRecord]) {
        self.error = catalog.warning.clone();
        self.categories = catalog.categories();
        if !self.categories.contains(&self.category) {
            self.category.clear();
        }
        self.filtered = catalog.matching(&self.search, &self.category);
        self.filter_key = (self.search.clone(), self.category.clone());
        self.installed = catalog.installed_ids(apps);
        self.catalog = Some(Arc::new(catalog));
        self.icons.clear();
        self.failures.clear();
        // Keep in-flight requests tracked so refresh cannot exceed the queue bound.
        self.requested = self.pending.clone();
    }
    pub(super) fn refresh_installed(&mut self, apps: &[AppRecord]) {
        if let Some(catalog) = &self.catalog {
            self.installed = catalog.installed_ids(apps);
        }
    }
    pub(super) fn receive_icon(
        &mut self,
        ctx: &egui::Context,
        id: String,
        result: Result<(Vec<u8>, [usize; 2]), String>,
    ) {
        self.pending.remove(&id);
        if let Ok((bytes, size)) = result {
            self.failures.remove(&id);
            if self.icons.len() >= 128
                && let Some(oldest) = self
                    .icons
                    .iter()
                    .min_by_key(|(_, (_, tick))| *tick)
                    .map(|(id, _)| id.clone())
            {
                self.icons.remove(&oldest);
                self.requested.remove(&oldest);
            }
            let texture = ctx.load_texture(
                format!("catalog-{id}"),
                egui::ColorImage::from_rgba_unmultiplied(size, &bytes),
                egui::TextureOptions::LINEAR,
            );
            self.icons.insert(id, (texture, ctx.cumulative_frame_nr()));
        } else {
            self.requested.remove(&id);
            let attempts = self
                .failures
                .get(&id)
                .map_or(1, |failure| failure.attempts.saturating_add(1));
            let delay = Duration::from_secs(if attempts == 1 { 30 } else { 120 });
            self.failures.insert(
                id,
                IconFailure {
                    attempts,
                    retry_at: Instant::now() + delay,
                },
            );
            if attempts < 3 {
                ctx.request_repaint_after(delay);
            }
        }
    }
}

impl AppVault {
    pub(super) fn store_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("AppImage Store");
            if theme::action(ui, "Refresh", ButtonKind::Secondary, !self.store.loading).clicked() {
                self.store.loading = true;
                self.store.error = None;
                self.backend.send(Command::LoadCatalog(true));
            }
            if self.store.loading {
                ui.spinner();
            }
        });
        ui.label(RichText::new("Discover apps from the AppImage community catalog. Install into your Applications folder with a desktop launcher.").weak());
        ui.add_space(14.);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.store.search)
                    .hint_text("Search apps, descriptions, or publishers…")
                    .desired_width(ui.available_width().min(380.)),
            );
            egui::ComboBox::from_id_salt("store-category")
                .selected_text(category_label(&self.store.category))
                .width(180.)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.store.category, String::new(), "All categories");
                    for category in &self.store.categories {
                        ui.selectable_value(
                            &mut self.store.category,
                            category.clone(),
                            category_label(category),
                        );
                    }
                });
        });
        if let Some(error) = &self.store.error {
            ui.add_space(8.);
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(catalog) = self.store.catalog.clone() else {
            ui.add_space(35.);
            ui.label(if self.store.loading {
                "Loading the online catalog…"
            } else {
                "Select Refresh to load the online catalog."
            });
            return;
        };
        if self.store.filter_key.0 != self.store.search
            || self.store.filter_key.1 != self.store.category
        {
            self.store.filtered = catalog.matching(&self.store.search, &self.store.category);
            self.store.filter_key = (self.store.search.clone(), self.store.category.clone());
        }
        ui.add_space(8.);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} of {} applications",
                    self.store.filtered.len(),
                    catalog.entries.len()
                ))
                .small()
                .weak(),
            );
            if ui.link("Catalog website").clicked() {
                self.backend
                    .send(Command::OpenUrl(crate::catalog::HOME.into()));
            }
            ui.label(
                RichText::new("Publisher links come from a community-maintained catalog.")
                    .small()
                    .weak(),
            );
        });
        ui.add_space(12.);
        if self.store.filtered.is_empty() {
            ui.label("No applications match this search and category.");
            return;
        }
        let indices = self.store.filtered.clone();
        let columns = ((ui.available_width() + 12.) / 285.).floor().max(1.) as usize;
        let width = (ui.available_width() - (columns - 1) as f32 * 12.) / columns as f32;
        egui::ScrollArea::vertical()
            .id_salt("store-applications")
            .auto_shrink([false, false])
            .show_rows(ui, 238., indices.len().div_ceil(columns), |ui, rows| {
                for row in rows {
                    ui.horizontal_top(|ui| {
                        for index in indices.iter().skip(row * columns).take(columns) {
                            let entry = &catalog.entries[*index];
                            ui.allocate_ui_with_layout(
                                Vec2::new(width, 238.),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| self.store_card(ui, entry, width),
                            );
                        }
                    });
                }
            });
    }
    fn store_card(&mut self, ui: &mut egui::Ui, entry: &crate::catalog::Entry, width: f32) {
        let palette = theme::Palette::of(ui);
        egui::Frame::new().fill(palette.surface).stroke(Stroke::new(1., palette.border)).corner_radius(12).inner_margin(16)
            .show(ui, |ui| {
                ui.set_width((width - 34.).max(100.));
                ui.set_min_height(194.);
                ui.horizontal(|ui| {
                    self.store_icon(ui, entry);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&entry.name).size(17.).strong()).truncate()).on_hover_text(&entry.name);
                        if !entry.author.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&entry.author).small().weak()).truncate());
                        }
                    });
                });
                let description = if entry.description.is_empty() { "No description available" } else { &entry.description };
                ui.add(egui::Label::new(description).truncate()).on_hover_text(description);
                let categories = entry.categories.iter().take(2).map(|c| category_label(c)).collect::<Vec<_>>().join(" · ");
                ui.add(egui::Label::new(RichText::new(categories).small().weak()).truncate());
                let source = entry.source.as_ref().map(|s| s.url.trim_start_matches("https://")).unwrap_or("No automatic install link available");
                ui.add(egui::Label::new(RichText::new(source).size(10.).weak()).truncate()).on_hover_text(source);
                if self.github.busy && self.github.store_entry.as_deref() == Some(entry.id.as_str()) {
                    if let Some(progress) = self.progress.get(crate::installer::ID) {
                        let fraction = progress.total.filter(|n| *n > 0).map_or(0., |n| progress.downloaded as f32 / n as f32);
                        ui.horizontal(|ui| {
                            let caption = if progress.phase.starts_with("Downloading") {
                                format!("{} · {}/s", size_label(progress.downloaded), size_label(progress.bytes_per_second as u64))
                            } else { progress.phase.clone() };
                            ui.add(egui::ProgressBar::new(fraction).desired_width((ui.available_width() - 40.).max(30.))
                                .animate(self.config.animations).text(caption)).on_hover_text(&progress.phase);
                            if ui.small_button("×").on_hover_text("Cancel installation").clicked() {
                                self.github.automatic = false;
                                self.github.cancelled = true;
                                self.backend.send(Command::Cancel(crate::installer::ID.into()));
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Finding AppImage…");
                            if ui.small_button("×").on_hover_text("Cancel installation").clicked() {
                                self.github.automatic = false;
                                self.github.cancelled = true;
                                self.backend.send(Command::Cancel(crate::installer::ID.into()));
                            }
                        });
                    }
                } else {
                    ui.horizontal_wrapped(|ui| {
                        if self.store.installed.contains(&entry.id) {
                            theme::action(ui, "Installed", ButtonKind::Secondary, false);
                        } else if theme::action(ui, "Install", ButtonKind::Primary, entry.source.is_some() && !self.github.busy)
                            .on_hover_text("Download from the displayed publisher source, validate, and create its desktop launcher").clicked()
                        {
                            self.begin_store_install(entry);
                        }
                        if theme::action(ui, "Catalog page", ButtonKind::Quiet, true).clicked() {
                            self.backend.send(Command::OpenUrl(entry.page.clone()));
                        }
                    });
                }
            });
    }
    fn begin_store_install(&mut self, entry: &crate::catalog::Entry) {
        if let Some(editor) = github_install::GithubInstaller::for_store(entry) {
            match editor.value() {
                Ok(source) => {
                    self.backend
                        .send(Command::FindSource(source, Some(entry.name.clone())));
                    self.github = editor;
                }
                Err(error) => {
                    self.store.error = Some(format!("Cannot install {}: {error:#}", entry.name))
                }
            }
        }
    }
    fn store_icon(&mut self, ui: &mut egui::Ui, entry: &crate::catalog::Entry) {
        if let Some((texture, tick)) = self.store.icons.get_mut(&entry.id) {
            *tick = ui.ctx().cumulative_frame_nr();
            ui.add(egui::Image::new(&*texture).fit_to_exact_size(Vec2::splat(48.)));
            return;
        }
        if let Some(url) = &entry.icon
            && self.store.failures.get(&entry.id).is_none_or(|failure| {
                if failure.attempts >= 3 {
                    return false;
                }
                let remaining = failure.retry_at.saturating_duration_since(Instant::now());
                if !remaining.is_zero() {
                    ui.ctx().request_repaint_after(remaining);
                }
                remaining.is_zero()
            })
            && self.store.pending.len() < 8
            && self.store.requested.insert(entry.id.clone())
        {
            self.store.pending.insert(entry.id.clone());
            self.backend
                .send(Command::CatalogIcon(entry.id.clone(), url.clone()));
        }
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(48.), egui::Sense::hover());
        if self.store.failures.contains_key(&entry.id) {
            response.on_hover_text("The app icon could not be loaded. Refresh the Store to retry.");
        } else if self.store.pending.contains(&entry.id) {
            response.on_hover_text("Loading the app icon…");
        }
        let palette = theme::Palette::of(ui);
        ui.painter().rect_filled(rect, 10, palette.control);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            entry
                .name
                .chars()
                .next()
                .unwrap_or('A')
                .to_uppercase()
                .to_string(),
            egui::FontId::proportional(23.),
            palette.accent,
        );
    }
}
fn category_label(category: &str) -> &str {
    match category {
        "" => "All categories",
        "AudioVideo" => "Multimedia",
        "Network" => "Internet & communication",
        "Development" => "Developer tools",
        "Graphics" => "Graphics & photography",
        "Game" => "Games",
        "Office" => "Productivity",
        "Utility" => "Utilities",
        "System" => "System tools",
        _ => category,
    }
}
