use super::*;

#[derive(Default)]
pub(super) struct GithubInstaller {
    pub open: bool,
    pub busy: bool,
    pub plan: Option<Box<crate::installer::InstallPlan>>,
    pub error: Option<String>,
    pub choices: Vec<AssetChoice>,
    url: String,
    pattern: String,
}

impl AppVault {
    pub(super) fn github_install_dialog(&mut self, ctx: &egui::Context) {
        if !self.github.open {
            return;
        }
        let mut editor = std::mem::take(&mut self.github);
        let mut open = true;
        let mut close = false;
        egui::Window::new("Add from GitHub")
            .id(egui::Id::unique("github-install-dialog"))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .vscroll(true)
            .default_width(520.)
            .show(ctx, |ui| {
                ui.label("Paste the application's official GitHub repository link.");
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
                if !editor.choices.is_empty() {
                    ui.label("This repository publishes several applications or variants. Choose a file:");
                    ui.add_enabled_ui(!editor.busy, |ui| {
                        for choice in &editor.choices {
                            ui.radio_value(&mut editor.pattern, choice.pattern.clone(), &choice.name);
                        }
                    });
                }
                let valid = crate::providers::github::repository_url(editor.url.trim()).is_ok();
                if !editor.url.trim().is_empty() && !valid {
                    ui.label(RichText::new("Use a full https://github.com/owner/repository link.").small().weak());
                }
                if theme::action(ui, "Find AppImage", ButtonKind::Secondary,
                    !editor.busy && valid && (editor.choices.is_empty() || !editor.pattern.is_empty()))
                    .clicked()
                {
                    editor.busy = true;
                    editor.error = None;
                    editor.plan = None;
                    self.backend.send(Command::FindGithub(editor.url.clone(), editor.pattern.clone()));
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
                    ui.label("The download will be validated and added to your application menu. This repository is saved for future updates.");
                    ui.label(RichText::new("Install only from a repository you trust. The application won't be launched automatically.").small().weak());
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
                        self.backend.send(Command::Cancel(crate::installer::ID.into()));
                    }
                } else if theme::action(ui, "Close", ButtonKind::Quiet, true).clicked() {
                    close = true;
                }
            });
        editor.open = open && !close;
        if !open && editor.busy {
            self.backend
                .send(Command::Cancel(crate::installer::ID.into()));
        }
        self.github = editor;
    }
}
