use anyhow::{Context, Result};
fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "appvault=info".into()),
        )
        .init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("AppVault {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!(
                "AppVault — native Linux AppImage manager\n\nUsage: appvault [--help | --version | --inspect FILE | --scan DIRECTORY]\n\n--inspect and --scan are read-only and print JSON. Inspection never executes AppImages.\nRun without arguments to open the graphical interface."
            );
            return Ok(());
        }
        Some("--inspect") => {
            let path =
                std::path::PathBuf::from(args.get(1).context("Usage: appvault --inspect FILE")?);
            let tmp = tempfile::tempdir()?;
            let m = appvault::metadata::inspect(&path, tmp.path(), "inspect")?;
            println!("{}", serde_json::to_string_pretty(&m)?);
            return Ok(());
        }
        Some("--scan") => {
            let dir =
                std::path::PathBuf::from(args.get(1).context("Usage: appvault --scan DIRECTORY")?)
                    .canonicalize()?;
            let config = appvault::config::Config {
                directory: dir,
                auto_integrate: false,
                ..Default::default()
            };
            let tmp = tempfile::tempdir()?;
            let result = appvault::scanner::scan(&config, &[], tmp.path(), false)?;
            for warning in result.warnings {
                eprintln!("{warning}");
            }
            println!("{}", serde_json::to_string_pretty(&result.apps)?);
            return Ok(());
        }
        Some(s) => anyhow::bail!("Unknown option: {s}. See --help"),
        None => {}
    }
    let config = appvault::config::Config::load()?;
    let icon = appvault::metadata::icon_png(include_bytes!("../packaging/appvault.svg"))?;
    let icon = image::load_from_memory(&icon)?.to_rgba8();
    let (w, h) = icon.dimensions();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("AppVault")
            .with_app_id("io.appvault.AppVault")
            .with_inner_size([1180., 780.])
            .with_min_inner_size([860., 580.])
            .with_icon(eframe::egui::IconData {
                rgba: icon.into_raw(),
                width: w,
                height: h,
            }),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "AppVault",
        options,
        Box::new(move |cc| Ok(Box::new(appvault::ui::AppVault::new(cc, config)?))),
    )
    .map_err(|e| anyhow::anyhow!("Unable to start the graphical interface: {e}"))
}
