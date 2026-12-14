use eframe::egui;

/// Shared artwork for the native window and the in-app brand texture.
pub fn icon_data() -> anyhow::Result<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../../Sync Package A Icon.png"))?
        .resize(256, 256, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (width, height) = image.dimensions();
    Ok(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}

pub(super) fn texture(ctx: &egui::Context) -> anyhow::Result<egui::TextureHandle> {
    let icon = icon_data()?;
    Ok(ctx.load_texture(
        "appvault-brand",
        egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        ),
        egui::TextureOptions::LINEAR,
    ))
}
