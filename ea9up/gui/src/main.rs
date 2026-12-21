//! ea9up GUI entry: install the bundled CJK-capable font (egui's defaults
//! have no CJK glyphs -- Chinese would render as boxes), pick the system
//! language, and run the app in ui.rs.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clock;
mod library;
mod ui;

use eframe::egui;
use std::io::Write as _;
rust_i18n::i18n!("locales");

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    init_logging();
    // eframe 0.29 + glow on Wayland flickers the desktop through the window;
    // drop the Wayland socket so winit falls back to Xwayland (stable x11).
    // winit 0.29 has no backend override env var (WINIT_UNIX_BACKEND removed)
    #[cfg(target_os = "linux")]
    std::env::remove_var("WAYLAND_DISPLAY");
    rust_i18n::set_locale(&sys_locale_or_default());

    // the OS shows the icon on its own background: dark theme -> light glyph
    let os_dark = os_theme_is_dark();
    log::info!("locale {}, os theme {}", sys_locale_or_default(), if os_dark { "dark" } else { "light" });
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
            log::info!("starting GUI");
            Ok(Box::new(ui::App::new(cc, true, true)))
        }),
    )
    .expect("egui startup failed");
}

/// Default info; `--log-level <lvl>` (or `=lvl`) on the command line or the
/// RUST_LOG env var overrides it.
// wasm: std stderr is a no-op, so env_logger's output never reaches the
// console -- mirror log records into console.info/warn/error instead
#[cfg(target_arch = "wasm32")]
fn init_logging() {
    struct ConsoleLogger;
    impl log::Log for ConsoleLogger {
        fn enabled(&self, meta: &log::Metadata) -> bool {
            meta.level() <= log::Level::Debug
        }
        fn log(&self, record: &log::Record) {
            let line = format!("[{:5}] {}: {}", record.level(), record.target(), record.args());
            match record.level() {
                log::Level::Error => web_sys::console::error_1(&line.into()),
                log::Level::Warn => web_sys::console::warn_1(&line.into()),
                _ => web_sys::console::info_1(&line.into()),
            }
        }
        fn flush(&self) {}
    }
    let _ = log::set_boxed_logger(Box::new(ConsoleLogger));
    log::set_max_level(log::LevelFilter::Debug);
}

#[cfg(not(target_arch = "wasm32"))]
fn init_logging() {
    let args: Vec<String> = std::env::args().collect();
    let mut level = None;
    let mut i = 1;
    while i < args.len() {
        if let Some(v) = args[i].strip_prefix("--log-level=") {
            level = Some(v.to_string());
        } else if args[i] == "--log-level" {
            level = args.get(i + 1).cloned();
            i += 1;
        }
        i += 1;
    }
    // debug build -> DEBUG, release build -> INFO; by default only the
    // ea9up crates log (the trailing `off` silences third-party crates)
    let default_level = if cfg!(debug_assertions) { "debug" } else { "info" };
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        format!("ea9up_core={default_level},ea9up_cli={default_level},ea9up_gui={default_level},off"),
    ));
    if let Some(l) = level {
        b.parse_filters(&l);
    }
    // windows_subsystem hides stdout in release builds: log to a file there
    // so flash problems are diagnosable on user machines
    if cfg!(all(target_os = "windows", not(debug_assertions))) {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::temp_dir().join("ea9up.log"))
            .ok();
        if let Some(f) = f {
            b.target(env_logger::Target::Pipe(Box::new(f)));
        }
    }
    // default hook writes to stderr -- invisible on Windows release; mirror
    // panics into the logger so ea9up.log carries payload and location
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let loc = info.location().map(|l| l.to_string()).unwrap_or_else(|| "?".into());
        let payload = info
            .payload()
            .downcast_ref::<&str>().map(|s| *s)
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        log::error!("panic at {loc}: {payload}");
    }));
    // wasm has no SystemTime (buf.timestamp() would panic): plain format there
    #[cfg(not(target_arch = "wasm32"))]
    b.format(|buf, rec| {
        let (file, line) = (
            rec.file().unwrap_or("?").trim_end_matches(".rs"),
            rec.line().unwrap_or(0),
        );
        writeln!(
            buf,
            "[{}] {:5} [{file}:{line}] {}",
            buf.timestamp(),
            rec.level(),
            rec.args()
        )
    });
    #[cfg(target_arch = "wasm32")]
    b.format(|buf, rec| writeln!(buf, "[{:5}] {}", rec.level(), rec.args()));
    b.init();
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
#[cfg(not(target_arch = "wasm32"))]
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

#[cfg(target_arch = "wasm32")]
fn os_theme_is_dark() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten())
        .map(|m| m.matches())
        .unwrap_or(true)
}

// web entry: trunk calls wasm-bindgen's `start`
// bin target needs a main for the wasm build; wasm-bindgen `start` is the real entry
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
fn web_main() {
    use wasm_bindgen::JsCast;
    init_logging();
    rust_i18n::set_locale(&sys_locale_or_default());
    // host page preferences via query string (?theme=light&lang=en); the
    // blog passes its own theme/lang so the flasher matches the site
    let query = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let lang_zh = !query.contains("lang=en");
    let dark = !query.contains("theme=light");
    wasm_bindgen_futures::spawn_local(async move {
        let web_options = eframe::WebOptions::default();
        eframe::WebRunner::new()
            .start(
                web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.get_element_by_id("ea9up-canvas"))
                    .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
                    .expect("canvas #ea9up-canvas not found"),
                web_options,
                Box::new(move |cc| {
                    install_fonts(cc);
                    Ok(Box::new(ui::App::new(cc, lang_zh, dark)) as Box<dyn eframe::App>)
                }),
            )
            .await
            .expect("eframe web startup failed");
    });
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
