use super::*;

#[derive(Default)]
pub(super) struct GithubInstaller {
    pub open: bool,
    pub busy: bool,
    pub plan: Option<Box<crate::installer::InstallPlan>>,
    pub error: Option<String>,
    pub choices: Vec<AssetChoice>,
    pub store_entry: Option<String>,
    pub store_name: Option<String>,
    pub automatic: bool,
    pub cancelled: bool,
    source: Option<UpdateSource>,
    url: String,
    pattern: String,
}
impl GithubInstaller {
    pub(super) fn for_store(entry: &crate::catalog::Entry) -> Option<Self> {
        Some(Self {
            busy: true,
            store_entry: Some(entry.id.clone()),
            store_name: Some(entry.name.clone()),
            automatic: true,
            url: entry.source.as_ref()?.url.clone(),
            source: entry.source.clone(),
            ..Default::default()
        })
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
        source.verified = true; // An explicit install click confirms this displayed source.
        crate::installer::normalize_source(source)
    }
}

impl AppVault {
    pub(super) fn github_install_dialog(&mut self, ctx: &egui::Context) {
        if !self.github.open {
            return;
        }
        let mut editor = std::mem::take(&mut self.github);
        let mut open = true;
        let mut close = false;
        let title = editor
            .store_name
            .as_ref()
            .map(|name| format!("Install · {name}"))
            .unwrap_or_else(|| "Add from GitHub".into());
        egui::Window::new(title)
            .id(egui::Id::unique("github-install-dialog"))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .vscroll(true)
            .default_width(520.)
            .show(ctx, |ui| {
                ui.label(if editor.store_entry.is_some() { "Download source from the AppImage community catalog." } else { "Paste the application's official GitHub repository link." });
                let edited = ui.add_enabled(
                    !editor.busy,
                    egui::TextEdit::singleline(&mut editor.url)
                        .hint_text("https://github.com/owner/repository")
                        .desired_width(f32::INFINITY),
                );
                if edited.changed() {
                    editor.plan = None;
                    editor.error = None;
                    editor.choices.clear();
                    editor.pattern.clear();
                }
                ui.label(RichText::new(format!(
                    "Install folder: {}", self.config.directory.display()
                )).small().weak());
                ui.label(RichText::new(if self.config.prerelease {
                    "Channel: stable and prerelease"
                } else { "Channel: stable" }).small().weak());
                if let Some(error) = &editor.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if editor.error.is_some()
                    && let Ok(source) = editor.value()
                    && source.kind == SourceKind::GitHub
                {
                    let releases = format!("{}/releases", source.url.trim_end_matches('/'));
                    if theme::action(ui, "Open releases", ButtonKind::Secondary, !editor.busy).clicked() {
                        self.backend.send(Command::OpenUrl(releases));
                    }
                }
                if !editor.choices.is_empty() {
                    ui.label("This repository publishes several applications or variants. Choose a file:");
                    ui.add_enabled_ui(!editor.busy, |ui| {
                        for choice in &editor.choices {
                            ui.radio_value(&mut editor.pattern, choice.pattern.clone(), &choice.name);
                        }
                    });
                }
                let valid = editor.value().is_ok();
                if !editor.url.trim().is_empty() && !valid {
                    ui.label(RichText::new("Enter a valid HTTPS repository or AppImage download URL for this provider.").small().weak());
                }
                if theme::action(ui, "Find AppImage", ButtonKind::Secondary,
                    !editor.busy && valid && (editor.choices.is_empty() || !editor.pattern.is_empty()))
                    .clicked()
                {
                    editor.busy = true;
                    editor.error = None;
                    editor.plan = None;
                    if let Ok(source) = editor.value() {
                        self.backend.send(Command::FindSource(source, editor.store_name.clone()));
                    }
                }
                if let Some(plan) = &editor.plan {
                    ui.separator();
                    ui.label(RichText::new(&plan.release.asset_name).strong());
                    ui.label(format!("Version: {} · {} · {}",
                        if plan.release.version.is_empty() { "Unknown" } else { &plan.release.version },
                        plan.architecture,
                        plan.release.size.map(size_label).unwrap_or_else(|| "Unknown size".into())));
                    if let Ok(path) = plan.path() {
                        ui.label(RichText::new(path.display().to_string()).small().weak());
                    }
                    ui.label("The download will be validated and added to your application menu. This source is saved for future updates.");
                    ui.label(RichText::new("Install only from a publisher you trust. The application won't be launched automatically.").small().weak());
                    if theme::action(ui, "Install and integrate", ButtonKind::Primary, !editor.busy).clicked() {
                        editor.busy = true;
                        editor.error = None;
                        self.backend.send(Command::InstallGithub(plan.clone()));
                    }
                }
                if editor.busy {
                    ui.separator();
                    ui.horizontal(|ui| { ui.spinner(); ui.label("Working in the background…"); });
                    if let Some(progress) = self.progress.get(crate::installer::ID) {
                        let fraction = progress.total.filter(|n| *n > 0)
                            .map_or(0., |n| progress.downloaded as f32 / n as f32);
                        ui.add(egui::ProgressBar::new(fraction).animate(self.config.animations).text(&progress.phase));
                        ui.label(format!("{} downloaded · {}/s", size_label(progress.downloaded), size_label(progress.bytes_per_second as u64)));
                    }
                    if theme::action(ui, "Cancel", ButtonKind::Secondary, true).clicked() {
                        editor.cancelled = editor.store_entry.is_some();
                        editor.automatic = false;
                        self.backend.send(Command::Cancel(crate::installer::ID.into()));
                    }
                } else if theme::action(ui, "Close", ButtonKind::Quiet, true).clicked() {
                    close = true;
                }
            });
        editor.open = open && !close;
        if !open && editor.busy {
            editor.cancelled = editor.store_entry.is_some();
            editor.automatic = false;
            self.backend
                .send(Command::Cancel(crate::installer::ID.into()));
        }
        self.github = editor;
    }
}
