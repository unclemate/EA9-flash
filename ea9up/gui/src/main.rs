//! ea9up GUI entry: install the bundled CJK-capable font (egui's defaults
//! have no CJK glyphs -- Chinese would render as boxes), pick the system
//! language, and run the app in ui.rs.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use eframe::egui;
rust_i18n::i18n!("locales");

fn main() {
    // eframe 0.29 + glow on Wayland flickers the desktop through the window;
    // drop the Wayland socket so winit falls back to Xwayland (stable x11).
    // winit 0.29 has no backend override env var (WINIT_UNIX_BACKEND removed)
    #[cfg(target_os = "linux")]
    std::env::remove_var("WAYLAND_DISPLAY");
    rust_i18n::set_locale(&sys_locale_or_default());

    // the OS shows the icon on its own background: dark theme -> light glyph
    let os_dark = os_theme_is_dark();
    let logo = ui::logo_image(os_dark);
    let icon = egui::IconData {
        width: logo.width() as u32,
        height: logo.height() as u32,
        rgba: logo.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect(),
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([504.0_f32, 735.0_f32])
            .with_resizable(false)
            .with_title(rust_i18n::t!("app_title").to_string())
            .with_icon(std::sync::Arc::new(icon)),
        ..Default::default()
    };
    eframe::run_native(
        &rust_i18n::t!("app_title"),
        native,
        Box::new(|cc| {
            install_fonts(cc);
            Ok(Box::new(ui::App::new(cc)))
        }),
    )
    .expect("egui startup failed");
}

fn sys_locale_or_default() -> String {
    sys_locale::get_locale()
        .unwrap_or_else(|| "en".into())
        .starts_with("zh")
        .then(|| "zh".to_string())
        .unwrap_or_else(|| "en".to_string())
}

/// OS theme detection: dark-light first (portal / registry / defaults),
/// then gsettings directly -- X11 sessions without the portal report
/// "light" even on a dark desktop.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn os_theme_is_dark() -> bool {
    if dark_light::detect() == dark_light::Mode::Dark {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output()
        {
            if String::from_utf8_lossy(&out.stdout).contains("dark") {
                return true;
            }
        }
    }
    false
}

fn install_fonts(cc: &eframe::CreationContext<'_>) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".into(),
        egui::FontData::from_static(include_bytes!("../assets/NotoSansSC-subset.ttf"))
            .into(),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("cjk".into());
    }
    cc.egui_ctx.set_fonts(fonts);
}
