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
    selected: Option<crate::catalog::Entry>,
    screenshot_index: usize,
    screenshot: Option<(String, Result<egui::TextureHandle, String>)>,
    screenshot_pending: HashSet<String>,
}
struct IconFailure {
    attempts: u8,
    retry_at: Instant,
}
impl Store {
    pub(super) fn receive_screenshot(
        &mut self,
        ctx: &egui::Context,
        url: String,
        result: Result<(Vec<u8>, [usize; 2]), String>,
    ) {
        self.screenshot_pending.remove(&url);
        if self
            .selected
            .as_ref()
            .and_then(|entry| entry.screenshots.get(self.screenshot_index))
            != Some(&url)
        {
            return;
        }
        self.screenshot = Some((
            url,
            result.map(|(bytes, size)| {
                ctx.load_texture(
                    "store-screenshot",
                    egui::ColorImage::from_rgba_unmultiplied(size, &bytes),
                    egui::TextureOptions::LINEAR,
                )
            }),
        ));
    }
    pub(super) fn set_catalog(&mut self, catalog: crate::catalog::Catalog, apps: &[AppRecord]) {
        self.error = catalog.warning.clone();
        if let Some(selected) = &mut self.selected
            && let Some(updated) = catalog.entries.iter().find(|entry| entry.id == selected.id)
        {
            *selected = updated.clone();
            self.screenshot_index = self
                .screenshot_index
                .min(selected.screenshots.len().saturating_sub(1));
        }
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
        let mut details = false;
        let response = ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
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
                        if theme::action(ui, "Details", ButtonKind::Quiet, true).clicked() {
                            details = true;
                        }
                        let link = entry.source.as_ref().map_or(&entry.page, |source| &source.url);
                        if theme::action(ui, "Open link", ButtonKind::Quiet, true)
                            .on_hover_text(format!("Open {link} in your default browser")).clicked()
                        {
                            self.backend.send(Command::OpenUrl(link.clone()));
                        }
                    });
                }
            });
        }).response.on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("View details for {}", entry.name),
            )
        });
        if details || response.clicked() {
            self.store.selected = Some(entry.clone());
            self.store.screenshot_index = 0;
            self.store.screenshot = None;
        }
    }
    pub(super) fn store_details(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.store.selected.clone() else {
            return;
        };
        let mut open = true;
        let size = details_size(ctx.content_rect().size());
        egui::Window::new("Application details")
            .id(egui::Id::unique("store-details"))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(20))
            .fixed_size(size)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    self.store_icon(ui, &entry);
                    ui.vertical(|ui| {
                        ui.heading(&entry.name);
                        if !entry.author.is_empty() {
                            ui.label(RichText::new(&entry.author).weak());
                        }
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    if self.store.installed.contains(&entry.id) {
                        theme::action(ui, "Installed", ButtonKind::Secondary, false);
                    } else if theme::action(ui, "Install", ButtonKind::Primary, entry.source.is_some() && !self.github.busy).clicked() {
                        self.begin_store_install(&entry);
                    }
                    if theme::action(ui, "Catalog page", ButtonKind::Quiet, true).clicked() {
                        self.backend.send(Command::OpenUrl(entry.page.clone()));
                    }
                });
                ui.add_space(8.);
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(("store-details-body", &entry.id))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.github.store_entry.as_deref() == Some(&entry.id) {
                            if self.github.busy {
                                if let Some(progress) = self.progress.get(crate::installer::ID) {
                                    let fraction = progress.total.filter(|n| *n > 0).map_or(0., |n| progress.downloaded as f32 / n as f32);
                                    ui.add(egui::ProgressBar::new(fraction).animate(self.config.animations).text(&progress.phase));
                                } else {
                                    ui.horizontal(|ui| { ui.spinner(); ui.label("Finding AppImage…"); });
                                }
                                if theme::action(ui, "Cancel installation", ButtonKind::Secondary, true).clicked() {
                                    self.github.automatic = false;
                                    self.github.cancelled = true;
                                    self.backend.send(Command::Cancel(crate::installer::ID.into()));
                                }
                            }
                            if let Some(error) = &self.github.error {
                                ui.colored_label(ui.visuals().error_fg_color, error);
                            }
                        }
                        let palette = theme::Palette::of(ui);
                        egui::Frame::new()
                            .fill(palette.input)
                            .corner_radius(10)
                            .inner_margin(16)
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                self.store_screenshots(ui, &entry, (size.y * 0.42).min(360.));
                            });
                        ui.add_space(12.);
                        ui.label(RichText::new("About this application").size(18.).strong());
                        if entry.source.is_none() {
                            ui.label("No automatic install source is available. See the catalog page for publisher links.");
                        }
                        ui.add_space(8.);
                        ui.label(if entry.description.is_empty() { "No description available." } else { &entry.description });
                        if !entry.categories.is_empty() {
                            ui.label(RichText::new(entry.categories.iter().map(|c| category_label(c)).collect::<Vec<_>>().join(" · ")).weak());
                        }
                        detail(ui, "License", entry.license.as_deref());
                        if let Some(source) = &entry.source {
                            detail(ui, "Download source", Some(&source.url));
                            ui.label(RichText::new("Publisher source from the community catalog. Install downloads and validates the AppImage and creates its desktop launcher.").small().weak());
                        }
                    });
            });
        if !open {
            self.store.selected = None;
            self.store.screenshot = None;
        }
    }
    fn store_screenshots(&mut self, ui: &mut egui::Ui, entry: &crate::catalog::Entry, height: f32) {
        ui.label(RichText::new("Screenshots").strong());
        if entry.screenshots.is_empty() {
            ui.label(RichText::new("No screenshots provided by the catalog.").weak());
        } else {
            if entry.screenshots.len() > 1 {
                ui.horizontal(|ui| {
                    if theme::action(
                        ui,
                        "Previous",
                        ButtonKind::Quiet,
                        self.store.screenshot_index > 0,
                    )
                    .clicked()
                    {
                        self.store.screenshot_index -= 1;
                    }
                    ui.label(format!(
                        "{} / {}",
                        self.store.screenshot_index + 1,
                        entry.screenshots.len()
                    ));
                    if theme::action(
                        ui,
                        "Next",
                        ButtonKind::Quiet,
                        self.store.screenshot_index + 1 < entry.screenshots.len(),
                    )
                    .clicked()
                    {
                        self.store.screenshot_index += 1;
                    }
                });
            }
            let url = &entry.screenshots[self.store.screenshot_index];
            if self
                .store
                .screenshot
                .as_ref()
                .is_some_and(|(loaded, _)| loaded != url)
            {
                self.store.screenshot = None;
            }
            match &self.store.screenshot {
                Some((_, Ok(texture))) => {
                    ui.vertical_centered(|ui| {
                        ui.add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(Vec2::new(ui.available_width(), height))
                                .alt_text(format!("Screenshot of {}", entry.name)),
                        );
                    });
                }
                Some((_, Err(error))) => {
                    ui.label("Screenshot unavailable.").on_hover_text(error);
                    if theme::action(ui, "Retry screenshot", ButtonKind::Secondary, true).clicked()
                    {
                        self.store.screenshot = None;
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading screenshot…");
                    });
                    if self.store.screenshot_pending.len() < 2
                        && self.store.screenshot_pending.insert(url.clone())
                    {
                        self.backend.send(Command::CatalogScreenshot(url.clone()));
                    }
                }
            }
        }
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
fn details_size(available: Vec2) -> Vec2 {
    Vec2::new(
        (available.x - 80.).clamp(0., 960.),
        (available.y - 80.).clamp(0., 800.),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_window_uses_more_space_and_fits_small_viewports() {
        assert_eq!(details_size(Vec2::new(1292., 1240.)), Vec2::new(960., 800.));
        assert_eq!(details_size(Vec2::new(860., 580.)), Vec2::new(780., 500.));
        for available in [Vec2::ZERO, Vec2::new(640., 480.), Vec2::new(1920., 1080.)] {
            let size = details_size(available);
            assert!(size.x >= 0. && size.x <= available.x);
            assert!(size.y >= 0. && size.y <= available.y);
        }
    }

    #[test]
    fn screenshot_responses_from_previous_selections_are_ignored() {
        let catalog = crate::catalog::parse(br#"{"version":1,"items":[{"name":"Example","screenshots":["Example/screenshot.png"]}]}"#, 1).unwrap();
        let entry = catalog.entries[0].clone();
        let url = entry.screenshots[0].clone();
        let mut store = Store {
            selected: Some(entry),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        store.screenshot_pending.insert("old.png".into());
        store.receive_screenshot(&ctx, "old.png".into(), Err("old failure".into()));
        assert!(store.screenshot.is_none());
        assert!(store.screenshot_pending.is_empty());
        store.receive_screenshot(&ctx, url.clone(), Err("unavailable".into()));
        assert!(
            matches!(&store.screenshot, Some((loaded, Err(error))) if loaded == &url && error == "unavailable")
        );
        store.screenshot_index = 3;
        store.set_catalog(catalog, &[]);
        assert_eq!(store.screenshot_index, 0);
        store.selected = None;
        store.screenshot = None;
        store.receive_screenshot(&ctx, url, Err("late response".into()));
        assert!(store.screenshot.is_none());
    }
}
