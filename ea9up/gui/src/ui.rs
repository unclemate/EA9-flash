//! The App: three sections mirroring the approved mockup, all device work
//! on a worker thread (mpsc -> egui repaint), everything locked from the
//! moment a write starts until verification finishes.

use eframe::egui;
#[cfg(not(target_arch = "wasm32"))]
use ea9up_core::block_on;
use ea9up_core::bootproto::BootProto;
use ea9up_core::cfg::CfgValue;
use ea9up_core::consts::{VID, PID};
use ea9up_core::error::{Error, Result};
use ea9up_core::lens_db;
use ea9up_core::lens_table::{self, FOCALS};
use ea9up_core::pipeline::{self, CfgChange};
use ea9up_core::sidecar::{self, Sidecar, SidecarEntry};

#[cfg(not(target_arch = "wasm32"))]
use ea9up_core::transport_hid;

/// wasm compile stub: the real WebHID transport replaces this in the web
/// tasks; everything here only has to type-check.
#[cfg(target_arch = "wasm32")]
pub(crate) mod transport_hid {
    use ea9up_core::error::{Error, Result};
    use ea9up_core::transport::Transport;
    use std::time::Duration;

    pub struct HidTransport;

    impl Transport for HidTransport {
        async fn send(&mut self, _payload: &[u8]) -> Result<()> {
            Err(Error::NoDevice)
        }
        async fn recv(&mut self, _timeout_ms: u32) -> Result<[u8; 64]> {
            Err(Error::NoDevice)
        }
    }

    pub fn open(_vid: u16, _pid: u16) -> Result<HidTransport> {
        Err(Error::NoDevice)
    }

    pub fn replug_settle() -> Duration {
        Duration::from_millis(800)
    }
}

/// File picker: native rfd.
#[cfg(not(target_arch = "wasm32"))]
fn pick_file(filter: &str, exts: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter(filter, exts).pick_file()
}

#[cfg(target_arch = "wasm32")]
const FIRMWARE_BASE: &str = "firmware";

/// One selectable firmware from the same-origin index at `firmware/index.json`.
/// `image` / `manifest` are file names relative to `FIRMWARE_BASE` (or
/// absolute / full URLs).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug)]
struct FirmwareEntry {
    label: String,
    image: String,
    manifest: String,
    /// debug build of the same version; the DEBUG checkbox is only
    /// enabled when this is present
    debug_image: Option<String>,
    /// this version ships ONLY the debug image (no release build yet):
    /// hidden from the list while the DEBUG toggle is unchecked
    debug_only: bool,
    /// a stock Techart image: flashed exactly as shipped -- no sidecar,
    /// no cfg write pass, the lens table has no effect on it
    stock: bool,
}

#[cfg(target_arch = "wasm32")]
fn firmware_url(file: &str) -> String {
    if file.starts_with("http://") || file.starts_with("https://") || file.starts_with('/') {
        file.to_string()
    } else {
        format!("{FIRMWARE_BASE}/{file}")
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn derive_manifest(image: &str) -> String {
    if let Some(base) = image.strip_suffix("-release.bin") {
        return format!("{base}-manifest.json");
    }
    let stem = image.rsplit_once('.').map(|(s, _)| s).unwrap_or(image);
    format!("{stem}-manifest.json")
}

/// The indices the firmware combo lists, and where the selection lands,
/// for the current DEBUG toggle: checked, the list narrows to firmwares
/// that ship a debug image, and a selection without one falls to the
/// first of them.
#[cfg_attr(not(test), allow(dead_code))]
fn firmware_list_for(
    entries: &[FirmwareEntry],
    sel: usize,
    debug: bool,
) -> (Vec<usize>, usize) {
    // A filter that hides everything lists everything instead: an empty
    // combo would have nothing to select.
    let listed: Vec<usize> = if debug {
        let dbg: Vec<usize> = (0..entries.len())
            .filter(|&i| entries[i].debug_image.is_some())
            .collect();
        if dbg.is_empty() {
            (0..entries.len()).collect()
        } else {
            dbg
        }
    } else {
        // unchecked: everything except versions that ship ONLY a debug
        // image (a release build for them is not published yet)
        let rel: Vec<usize> = (0..entries.len())
            .filter(|&i| !entries[i].debug_only)
            .collect();
        if rel.is_empty() {
            (0..entries.len()).collect()
        } else {
            rel
        }
    };
    // A selection that the current list does not contain (a debug-only
    // version while unchecked, or a non-debug one while checked) falls to
    // the first listed entry.
    let sel = if listed.contains(&sel) {
        sel
    } else {
        listed.first().copied().unwrap_or(sel)
    };
    (listed, sel)
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_firmware_index(text: &str) -> std::result::Result<Vec<FirmwareEntry>, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("firmware/index.json: {e}"))?;
    let arr = match &v {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(o) => o
            .get("firmwares")
            .and_then(|x| x.as_array())
            .ok_or_else(|| "firmware/index.json: missing \"firmwares\" array".to_string())?,
        _ => return Err("firmware/index.json: expected an array or object".into()),
    };
    let mut out = Vec::new();
    for item in arr {
        let entry = match item {
            serde_json::Value::String(s) => FirmwareEntry {
                label: s.clone(),
                image: s.clone(),
                manifest: derive_manifest(s),
                debug_image: None,
                debug_only: false,
                stock: false,
            },
            serde_json::Value::Object(o) => {
                let image = o
                    .get("image")
                    .or_else(|| o.get("file"))
                    .and_then(|x| x.as_str())
                    .ok_or_else(|| "firmware/index.json: entry missing \"image\"".to_string())?
                    .to_string();
                let manifest = o
                    .get("manifest")
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| derive_manifest(&image));
                let label = o
                    .get("name")
                    .or_else(|| o.get("label"))
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| image.clone());
                FirmwareEntry {
                    label,
                    image,
                    manifest,
                    debug_image: o
                        .get("debug_image")
                        .and_then(|x| x.as_str())
                        .map(str::to_string),
                    debug_only: o
                        .get("debug_only")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false),
                    stock: o.get("stock").and_then(|x| x.as_bool()).unwrap_or(false),
                }
            }
            _ => return Err("firmware/index.json: entry must be a string or object".into()),
        };
        out.push(entry);
    }
    if out.is_empty() {
        return Err("firmware/index.json: no firmwares listed".into());
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
async fn fetch_response(url: &str) -> std::result::Result<web_sys::Response, String> {
    use wasm_bindgen::JsCast;
    let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
    // CACHE-BUST every fetch: the site re-deploys index.json/lens.json --
    // and even the images -- in place, and a copy served from the browser's
    // own cache keeps a deleted app version alive indefinitely (2026-12-27
    // field report: a tab running 0.5.4 kept ignoring the new filter).
    let url = format!("{url}?t={}", js_sys::Date::now());
    let resp = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(&url))
        .await
        .map_err(|e| format!("{url}: {e:?}"))?;
    let resp: web_sys::Response = resp
        .dyn_into()
        .map_err(|_| format!("{url}: response is not a Response"))?;
    if !resp.ok() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    Ok(resp)
}

#[cfg(target_arch = "wasm32")]
async fn fetch_text(url: &str) -> std::result::Result<String, String> {
    let resp = fetch_response(url).await?;
    let val = wasm_bindgen_futures::JsFuture::from(
        resp.text().map_err(|e| format!("{url}: {e:?}"))?,
    )
    .await
    .map_err(|e| format!("{url}: {e:?}"))?;
    val.as_string().ok_or_else(|| format!("{url}: body is not text"))
}

#[cfg(target_arch = "wasm32")]
async fn fetch_bytes(url: &str) -> std::result::Result<Vec<u8>, String> {
    let resp = fetch_response(url).await?;
    let buf = wasm_bindgen_futures::JsFuture::from(
        resp.array_buffer().map_err(|e| format!("{url}: {e:?}"))?,
    )
    .await
    .map_err(|e| format!("{url}: {e:?}"))?;
    let arr = js_sys::Uint8Array::new(&buf);
    let mut out = vec![0u8; arr.length() as usize];
    arr.copy_to(&mut out);
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
async fn load_firmware_index() -> std::result::Result<Vec<FirmwareEntry>, String> {
    let url = format!("{FIRMWARE_BASE}/index.json");
    let text = fetch_text(&url).await?;
    log::info!("firmware index fetched from {url}");
    parse_firmware_index(&text)
}
use rust_i18n::t;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use crate::clock::now_ms;
use ea9up_core::transport::Transport;

const STOPS: [&str; 27] = [
    "f/1.4", "f/1.6", "f/1.8", "f/2.0", "f/2.2", "f/2.5", "f/2.8", "f/3.2",
    "f/3.5", "f/4.0", "f/4.5", "f/5.0", "f/5.6", "f/6.3", "f/7.1", "f/8.0",
    "f/9.0", "f/10", "f/11", "f/13", "f/14", "f/16", "f/18", "f/20", "f/22",
    "f/25", "f/29",
];

/// The dial stop as a UI-facing f-number string, e.g. "2.8" for f/2.8.
/// Nominal labels only: the raw AV grid value 2^(n/6) would show 3.66
/// for f/3.5 and 28.5 for f/29.
pub(crate) fn stop_label(av: u16) -> String {
    for s in STOPS {
        if let Ok(f) = s.trim_start_matches("f/").parse::<f64>() {
            if lens_table::av_from_f_number(f) == av {
                return s.trim_start_matches("f/").to_string();
            }
        }
    }
    String::new()
}

/// Exit-pupil values live in the firmware in tenths of a millimetre.
/// The UI shows and accepts millimetres (any positive number); these two
/// helpers are the single conversion boundary.
fn format_xpd_mm(raw: u16) -> String {
    format!("{}.{}", raw / 10, raw % 10)
}

fn parse_xpd_mm(input: &str) -> Option<u16> {
    let mm: f64 = input.trim().parse().ok()?;
    if !mm.is_finite() || mm <= 0.0 {
        return None;
    }
    let raw = (mm * 10.0).round();
    if !(1.0..=u16::MAX as f64).contains(&raw) {
        return None;
    }
    Some(raw as u16)
}

pub enum Command {
    /// Presence check while connected: version only, no cfg dump -- must
    /// not clobber a table the user is editing.
    Ping,
    /// Full rescan: version + cfg, plus the slot table per `TableHint`.
    Rescan { table: TableHint },
    /// Flash the image, then write the table's names/exit pupils to the
    /// device -- one button, two verified passes.
    FlashAndWrite { path: PathBuf, manifest: Option<PathBuf>, changes: Vec<CfgChange>,
        /// a stock Techart image: flash the raw bytes, no sidecar and no
        /// write pass -- the modded lens parameters do not exist there
        stock: bool,
        /// web: the picked image already in memory (native: None, read
        /// from `path`); sidecar patching has no disk on wasm
        image: Option<(String, Vec<u8>)>,
        /// web: the sidecar built from the table rows (native: None, the
        /// disk sidecar is applied inside patched_image)
        sidecar: Option<Sidecar>,
        /// web: the picked manifest json in memory (native: None)
        manifest_bytes: Option<(String, Vec<u8>)> },
    /// Dump the diagnostic trail (0x16000..0x18100); only offered when the
    /// diag probe found a tally row, i.e. a debug build has run here.
    DumpDiag,
}

/// How the worker should obtain the slot->av/focal table this rescan
pub enum TableHint {
    /// located via the local raw image -- one short read
    Addr(u32),
    /// scan the flash window structurally (several chunked reads)
    Scan,
    /// the GUI already holds a trusted table -- skip reading entirely
    Skip,
}

pub enum Msg {
    Params { version: (u8, u8, u8), lens: Option<u8>, hw: Option<u32>, journal: Option<Vec<(u16, u16)>>, sweep: Option<ea9up_core::cfg::CalSweep>, names: Vec<(u16, String)>, scales: Vec<(u16, u16)>, slot_focals: Option<Vec<(u16, u16)>>, diag: bool },
    /// the raw diagnostic trail, ready to save to a file
    DiagDump(Vec<u8>),
    NoDevice,
    MultipleDevices,
    Progress(f32),
    /// connect-phase read progress (0..1): check -> table -> cfg
    ReadProgress(f32),
    ReplugWait,
    /// the write-params pass started -- its progress/replug texts differ
    WritePhase,
    FlashDone,
    VerifiedOk { version: (u8, u8, u8) },
    /// Write-params pass verified -- no flash bar to pin at 100%.
    WriteDone { version: (u8, u8, u8) },
    /// Connected, version refreshed.  `reading` = a full cfg/table read is
    /// following (fresh rescan); false = a mere presence ping.
    Connected { version: (u8, u8, u8), reading: bool },
    Failed(String),
    Busy,
}

pub struct RowEdit {
    pub(crate) user_focal: String,
    pub(crate) stop: String,
    pub(crate) name: String,
    pub(crate) xpd: String,
    pub(crate) scale: String,
}

enum Phase {
    Idle,
    Working,
    Replug,
    Flashed,
}

/// Mockup A palette (docs/superpowers/specs/2026-12-08-ui-restyle-design.md)
const ACCENT: egui::Color32 = egui::Color32::from_rgb(31, 111, 235);
const DARK_BG: egui::Color32 = egui::Color32::from_rgb(22, 27, 34);
const DARK_CARD: egui::Color32 = egui::Color32::from_rgb(30, 34, 41);
const DARK_STROKE: egui::Color32 = egui::Color32::from_rgb(48, 54, 61);
const DARK_TEXT: egui::Color32 = egui::Color32::from_rgb(201, 209, 217);
const LIGHT_BG: egui::Color32 = egui::Color32::from_rgb(244, 246, 248);
const LIGHT_STROKE: egui::Color32 = egui::Color32::from_rgb(226, 230, 234);
const LIGHT_TEXT: egui::Color32 = egui::Color32::from_rgb(51, 51, 51);

fn status_ok(dark: bool) -> egui::Color32 {
    if dark { egui::Color32::from_rgb(63, 185, 80) } else { egui::Color32::from_rgb(26, 127, 55) }
}

fn status_err(dark: bool) -> egui::Color32 {
    if dark { egui::Color32::from_rgb(248, 81, 73) } else { egui::Color32::from_rgb(207, 34, 46) }
}

/// Card container for a section: rounded, 12px padding, palette stroke.
fn card<R>(ui: &mut egui::Ui, dark: bool, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let (fill, stroke) = if dark {
        (DARK_CARD, DARK_STROKE)
    } else {
        (egui::Color32::WHITE, LIGHT_STROKE)
    };
    egui::Frame::none()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0_f32, stroke))
        .rounding(8.0)
        .inner_margin(egui::Margin::symmetric(16.0, 12.0))
        .show(ui, |ui| {
            // every section spans the full width so the cards line up
            ui.set_min_width(ui.available_width());
            body(ui)
        })
        .inner
}

/// The bundled 128px logos, decoded once: the stock dark glyph for light
/// surfaces, and a light glyph for dark ones (dark card / dark OS theme).
pub fn logo_image(light_glyph: bool) -> egui::ColorImage {
    let png: &[u8] = if light_glyph {
        include_bytes!("../assets/logo-light.png")
    } else {
        include_bytes!("../assets/logo.png")
    };
    let img = image::load_from_memory(png).expect("bundled logo.png is valid");
    let img = img.to_rgba8();
    egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    )
}

fn visuals(dark: bool) -> egui::Visuals {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let (bg, text) = if dark { (DARK_BG, DARK_TEXT) } else { (LIGHT_BG, LIGHT_TEXT) };
    v.panel_fill = bg;
    v.window_fill = bg;
    v.extreme_bg_color = if dark { DARK_CARD } else { egui::Color32::WHITE };
    v.faint_bg_color = if dark { DARK_CARD } else { LIGHT_STROKE };
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, if dark { DARK_STROKE } else { LIGHT_STROKE });
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    v.override_text_color = Some(text);
    if dark {
        v.widgets.inactive.bg_fill = DARK_CARD;
        v.widgets.inactive.weak_bg_fill = DARK_CARD;
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, DARK_STROKE);
        v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(38, 43, 51);
        v.widgets.active.weak_bg_fill = egui::Color32::from_rgb(44, 50, 59);
    } else {
        // inputs on white cards need a visible border
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(208, 213, 218));
        v.widgets.hovered.weak_bg_fill = LIGHT_BG;
        v.widgets.active.weak_bg_fill = LIGHT_STROKE;
    }
    v
}

pub struct App {
    rx: mpsc::Receiver<Msg>,
    /// web: the picked image in memory; the slot is filled by the async
    /// file dialog task and drained once per frame
    web_image_slot: std::rc::Rc<std::cell::RefCell<Option<(String, Vec<u8>)>>>,
    web_image: Option<(String, Vec<u8>)>,
    web_manifest_slot: std::rc::Rc<std::cell::RefCell<Option<(String, Vec<u8>)>>>,
    web_manifest: Option<(String, Vec<u8>)>,
    /// web: the sidecar built from the table rows at save_sidecar time
    /// (no disk on wasm -- this is the only place it survives to flash)
    web_sidecar: Option<Sidecar>,
    #[cfg(target_arch = "wasm32")]
    firmware_list_slot: std::rc::Rc<
        std::cell::RefCell<Option<std::result::Result<Vec<FirmwareEntry>, String>>>,
    >,
    #[cfg(target_arch = "wasm32")]
    firmware_load_slot: std::rc::Rc<std::cell::RefCell<Option<std::result::Result<(), String>>>>,
    #[cfg(target_arch = "wasm32")]
    firmware_entries: Vec<FirmwareEntry>,
    #[cfg(target_arch = "wasm32")]
    firmware_sel: usize,
    #[cfg(target_arch = "wasm32")]
    debug_sel: bool,
    /// the selected firmware's debug image was probed and exists
    #[cfg(target_arch = "wasm32")]
    debug_ok: bool,
    #[cfg(target_arch = "wasm32")]
    debug_probe_slot:
        std::rc::Rc<std::cell::RefCell<Option<bool>>>,
    #[cfg(target_arch = "wasm32")]
    firmware_loading: bool,
    #[cfg(target_arch = "wasm32")]
    firmware_error: Option<String>,
    /// a Msg sender for the wasm connect-first wrapper (worker has its own)
    msg_tx: Sender<Msg>,
    cmd_tx: Sender<Command>,
    phase: Phase,
    version: Option<(u8, u8, u8)>,
    progress: f32,
    /// last flash verified -- keeps the bar pinned at 100% until the next one
    flash_ok: bool,
    scale_help: bool,
    xpd_help: bool,
    /// show only rows that carry any data (name/xpd/scale)
    only_with_data: bool,
    /// true once the help window has rendered at least one frame -- the
    /// click that OPENED it must not immediately close it
    scale_help_settled: bool,
    last_error: Option<String>,
    /// effective lens db (builtin or the sibling lens.json override)
    lens_list: Vec<lens_db::LensEntry>,
    /// startup lens.json load result: shown once as a note when it failed
    lens_load_slot: std::rc::Rc<std::cell::RefCell<Option<std::result::Result<usize, String>>>>,
    lens_note: Option<String>,
    rows: Vec<RowEdit>,
    sidecar_path: Option<PathBuf>,
    image_path: Option<PathBuf>,
    manifest_path: Option<PathBuf>,
    device_lens: Option<u8>,
    device_hw: Option<u32>,
    /// the picked hardware version and whether the user has picked it --
    /// rescan seeds the radio until then
    hw_sel: u32,
    hw_edited: bool,
    /// the three dial-gesture switches (HW bits 11-13); true = enabled
    gesture_inf: bool,
    gesture_macro: bool,
    gesture_identity: bool,
    gestures_edited: bool,
    device_journal: Option<Vec<(u16, u16)>>,
    /// the in-flight exit-pupil sweep row (CAL2), decoded -- None when no
    /// sweep is armed
    device_sweep: Option<ea9up_core::cfg::CalSweep>,
    /// the device's NAM2/DFS2 rows still carry the pre-migration focal
    /// keys: writing names/scales now would overwrite them with the
    /// table's (blank) view before the firmware can migrate them
    cfg_keys_legacy: bool,
    /// the next Params reply comes from a fresh connection: seed the
    /// table OVERWRITE-style so it shows the ring's real config
    fresh_connect: bool,
    /// the device's flash carries a diag tally row (a debug build ran here)
    diag_present: bool,
    /// the params-write pass is running (second round): pick its texts
    write_pass: bool,
    /// the device's live lens table: (select_av, focal) per slot, read at
    /// connect -- the journal's key source when the host writes xpd
    slot_table: Option<Vec<(u16, u16)>>,
    /// the flashed table may differ from the cached one (just flashed)
    table_dirty: bool,
    /// connected but the cfg/table read is still in flight
    reading_cfg: bool,
    /// real progress of the in-flight cfg read, 0..1
    read_progress: f32,
    /// when the last cfg read succeeded -- drives the transient note
    cfg_ok_at: Option<f64>,
    /// the flash pass is in its post-replug verification
    verifying: bool,
    /// the write pass is in its post-replug verification
    write_verifying: bool,
    /// flash start awaits the user's confirmation in the dialog
    confirm_flash: bool,
    lang_zh: bool,
    dark: bool,
    show_about: bool,
    /// wasm params-library popup state (fields exist on native too; the
    /// button/window are wasm-only)
    show_lib: bool,
    /// guards the click that opens the popup from closing it instantly
    lib_just_opened: bool,
    /// armed for a second-click delete confirmation
    lib_del_arm: Option<String>,
    lib_name: String,
    lib_note: Option<String>,
    /// cached about-dialog logo, keyed by glyph variant
    logo_tex: Option<(bool, egui::TextureHandle)>,
    /// next auto-rescan deadline: while idle and no device, poll once a
    /// second so plugging the EA9 fills the table without a manual rescan
    poll_at: f64,
    /// last frame's rendered content height -- drives the window-height
    /// auto-fit (no dead space below, nothing clipped)
    content_h: f32,
    content_w: f32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, lang_zh: bool, dark: bool) -> Self {
        // dark-first (mockup A); visuals(false) is the matching light theme
        cc.egui_ctx.set_visuals(visuals(dark));
        cc.egui_ctx.style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0_f32, 8.0_f32);
            s.spacing.button_padding = egui::vec2(12.0_f32, 5.0_f32);
        });
        rust_i18n::set_locale(if lang_zh { "zh" } else { "en" });
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let worker_tx = tx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        spawn_worker(cmd_rx, worker_tx);
        #[cfg(target_arch = "wasm32")]
        spawn_worker_web(cmd_rx, worker_tx);
        let web_image_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let web_manifest_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        #[cfg(target_arch = "wasm32")]
        let firmware_list_slot = {
            let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
            let task_slot = slot.clone();
            wasm_bindgen_futures::spawn_local(async move {
                *task_slot.borrow_mut() = Some(load_firmware_index().await);
            });
            slot
        };
        #[cfg(target_arch = "wasm32")]
        let firmware_load_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        // lens db: sibling lens.json overrides the builtin copy; the slot
        // carries the load result for one update() frame
        let lens_load_slot = {
            let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
            #[cfg(target_arch = "wasm32")]
            {
                let task_slot = slot.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let res = match fetch_text("lens.json").await {
                        Ok(text) => lens_db::set_override(&text).map_err(|e| e.to_string()),
                        Err(e) => Err(format!("lens.json: {e}")),
                    };
                    *task_slot.borrow_mut() = Some(res);
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let res = std::env::current_exe()
                    .map_err(|e| e.to_string())
                    .and_then(|p| {
                        let path = p.with_file_name("lens.json");
                        std::fs::read_to_string(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))
                            .and_then(|t| lens_db::set_override(&t).map_err(|e| e.to_string()))
                    });
                *slot.borrow_mut() = Some(res);
            }
            slot
        };
        let rows = FOCALS
            .iter()
            .map(|f| RowEdit { user_focal: f.to_string(), stop: stop_label(lens_table::select_av(*f)), name: String::new(), xpd: String::new(), scale: String::new() })
            .collect();
        let app = App {
            rx,
            web_image_slot,
            web_image: None,
            web_manifest_slot,
            web_manifest: None,
            web_sidecar: None,
            #[cfg(target_arch = "wasm32")]
            firmware_list_slot,
            #[cfg(target_arch = "wasm32")]
            firmware_load_slot,
            #[cfg(target_arch = "wasm32")]
            firmware_entries: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            firmware_sel: 0,
            #[cfg(target_arch = "wasm32")]
            debug_sel: false,
            #[cfg(target_arch = "wasm32")]
            debug_ok: false,
            #[cfg(target_arch = "wasm32")]
            debug_probe_slot: std::rc::Rc::new(std::cell::RefCell::new(None)),
            #[cfg(target_arch = "wasm32")]
            firmware_loading: false,
            #[cfg(target_arch = "wasm32")]
            firmware_error: None,
            msg_tx: tx.clone(),
            cmd_tx,
            phase: Phase::Idle,
            version: None,
            progress: 0.0,
            flash_ok: false,
            scale_help: false,
            xpd_help: false,
            only_with_data: false,
            scale_help_settled: false,
            last_error: None,
            lens_list: lens_db::lenses(),
            lens_load_slot,
            lens_note: None,
            rows,
            sidecar_path: None,
            image_path: None,
            manifest_path: None,
            device_lens: None,
            device_hw: None,
            hw_sel: 2,
            hw_edited: false,
            gesture_inf: true,
            gesture_macro: true,
            gesture_identity: true,
            gestures_edited: false,
            device_journal: None,
            device_sweep: None,
            cfg_keys_legacy: false,
            fresh_connect: false,
            diag_present: false,
            write_pass: false,
            slot_table: None,
            table_dirty: false,
            reading_cfg: false,
            read_progress: 0.0,
            cfg_ok_at: None,
            verifying: false,
            write_verifying: false,
            confirm_flash: false,
            lang_zh,
            dark,
            show_about: false,
            show_lib: false,
            lib_just_opened: false,
            lib_del_arm: None,
            lib_name: String::new(),
            lib_note: None,
            logo_tex: None,
            poll_at: 0.0,
            content_h: 0.0,
            content_w: 0.0,
        };
        app
    }

    fn table_addr(&self) -> Option<u32> {
        self.image_path.as_deref().and_then(table_addr)
    }

    fn table_hint(&self) -> TableHint {
        if self.slot_table.is_some() && !self.table_dirty {
            TableHint::Skip
        } else if let Some(a) = self.table_addr() {
            TableHint::Addr(a)
        } else {
            TableHint::Scan
        }
    }

    fn locked(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    #[cfg(target_arch = "wasm32")]
    fn poll_firmware_slots(&mut self) {
        let list_res = self.firmware_list_slot.borrow_mut().take();
        if let Some(res) = list_res {
            match res {
                Ok(entries) => {
                    log::info!("firmware index loaded: {} entries", entries.len());
                    self.firmware_entries = entries;
                    self.firmware_error = None;
                    if !self.firmware_entries.is_empty() {
                        self.select_firmware(0);
                    }
                }
                Err(e) => {
                    log::error!("firmware index load failed: {e}");
                    self.firmware_error = Some(e);
                }
            }
        }
        let load_res = self.firmware_load_slot.borrow_mut().take();
        if let Some(res) = load_res {
            self.firmware_loading = false;
            match res {
                Ok(()) => self.firmware_error = None,
                Err(e) => {
                    log::error!("firmware download failed: {e}");
                    self.firmware_error = Some(e);
                }
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn select_firmware(&mut self, idx: usize) {
        let Some(entry) = self.firmware_entries.get(idx).cloned() else { return };
        let debug = self.debug_sel && entry.debug_image.is_some();
        let image = if debug {
            entry.debug_image.clone().unwrap()
        } else {
            entry.image.clone()
        };
        let manifest = if debug {
            derive_manifest(&image)
        } else {
            entry.manifest.clone()
        };
        log::info!("selecting firmware: {} ({})", entry.label, image);
        self.firmware_sel = idx;
        self.firmware_loading = true;
        self.firmware_error = None;
        self.last_error = None;
        self.flash_ok = false;
        self.web_image = None;
        self.web_manifest = None;
        self.image_path = None;
        self.manifest_path = None;
        // the DEBUG checkbox may only be checked when the debug image is
        // really served: probe its manifest before enabling it
        self.debug_ok = false;
        let debug_probe_slot = self.debug_probe_slot.clone();
        if let Some(dbg) = entry.debug_image.clone() {
            let url = firmware_url(&derive_manifest(&dbg));
            wasm_bindgen_futures::spawn_local(async move {
                let ok = fetch_text(&url).await.is_ok();
                *debug_probe_slot.borrow_mut() = Some(ok);
            });
        }
        let image_slot = self.web_image_slot.clone();
        let manifest_slot = self.web_manifest_slot.clone();
        let load_slot = self.firmware_load_slot.clone();
        let manifest_url = firmware_url(&manifest);
        let image_url = firmware_url(&image);
        wasm_bindgen_futures::spawn_local(async move {
            let res = async {
                let m = fetch_text(&manifest_url).await?;
                let i = fetch_bytes(&image_url).await?;
                Ok::<_, String>((m, i))
            }
            .await;
            match res {
                Ok((manifest, image)) => {
                    log::info!("firmware downloaded: {} ({} bytes)", image_url, image.len());
                    *manifest_slot.borrow_mut() =
                        Some((manifest_url.clone(), manifest.into_bytes()));
                    *image_slot.borrow_mut() = Some((image_url.clone(), image));
                    *load_slot.borrow_mut() = Some(Ok(()));
                }
                Err(e) => {
                    *load_slot.borrow_mut() = Some(Err(e));
                }
            }
        });
    }

    fn try_msg(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Params { version, lens, hw, journal, sweep, names, scales, slot_focals, diag } => {
                    self.reading_cfg = false;
                    self.diag_present = diag;
                    // cfg read succeeded -- drop a leftover flash bar/status
                    self.flash_ok = false;
                    self.progress = 0.0;
                    self.cfg_ok_at = Some(now_ms());
                    self.version = Some(version);
                    self.device_lens = lens;
                    // journal values seed the table's xpd column; rows the
                    // device has no calibration for stay blank.  Only blank
                    // cells are seeded -- a Params arriving while the user is
                    // typing (queued rescans, a replug) must not erase input.
                    // the device's cfg tables are keyed by the FOCAL THE
                    // FIRMWARE TABLE CARRIES, which a sidecar may have
                    // patched -- seed by each row's effective focal
                    // the device's own lens table is the slot->focal truth:
                    // apply it first so cfg keys (which the firmware keys by
                    // focal) line up with the dial slots they belong to
                    if let Some(sf) = &slot_focals {
                        for (i, row) in self.rows.iter_mut().enumerate() {
                            if let Some(&(av, f)) = sf.get(i) {
                                if (10..=1000).contains(&f) {
                                    row.user_focal = f.to_string();
                                    row.stop = stop_label(av);
                                }
                            }
                        }
                    }
                    if slot_focals.is_some() {
                        self.slot_table = slot_focals.clone();
                        self.table_dirty = false;
                    }
                    // a fresh connection seeds the table OVERWRITE-style so
                    // the params bar shows the ring's real config; later
                    // refreshes (queued rescans, a replug poll) seed
                    // blank-cells-only so user input is never erased
                    let fresh = std::mem::take(&mut self.fresh_connect);
                    // on a fresh connect, match the table's density to the
                    // device: data present -> collapsed view, none -> full
                    if fresh {
                        self.only_with_data =
                            !names.is_empty() || !scales.is_empty() || journal.is_some();
                    }
                    // per-row journal key: the slot's dial select_av
                    let avs: Vec<u16> = (0..self.rows.len())
                        .map(|i| {
                            slot_focals
                                .as_ref()
                                .and_then(|sf| sf.get(i))
                                .map(|&(av, _)| av)
                                .unwrap_or_else(|| lens_table::select_av(FOCALS[i]))
                        })
                        .collect();
                    let dev_scale = |f: u16| {
                        scales.iter().find(|&&(k, _)| k == f).map(|&(_, v)| v)
                    };
                    let dev_xpd = |av: u16| {
                        journal.as_ref().and_then(|j| ea9up_core::cfg::journal_get(j, av))
                    };
                    let dev_name = |f: u16| {
                        names.iter().find(|&&(k, _)| k == f).map(|(_, n)| n.clone())
                    };
                    // a fresh refresh OVERWRITES cells the device has values
                    // for, but never blanks a cell the device lacks -- the
                    // table is the write authority, and a display refresh
                    // (which races the user's typing) must not erase input
                    // cfg records are keyed by the table entry's dial code,
                    // so names/scales seed off the same avs the journal does
                    for (i, row) in self.rows.iter_mut().enumerate() {
                        let key = avs[i];
                        // the xpd column mirrors the device's journal on
                        // EVERY rescan (user's choice): the journal is the
                        // learning's truth, so a stale cell is worse than a
                        // clobbered one.  names/scales keep blank-only
                        // seeding -- they are hand-maintained.
                        row.xpd = dev_xpd(avs[i])
                            .map(format_xpd_mm)
                            .unwrap_or_default();
                        if row.name.trim().is_empty() {
                            row.name = dev_name(key).unwrap_or_default();
                        }
                        if row.scale.trim().is_empty() {
                            row.scale =
                                dev_scale(key).map(|v| v.to_string()).unwrap_or_default();
                        }
                    }
                    self.device_journal = journal;
                    self.device_sweep = sweep;
                    self.device_hw = hw;
                    // seed the gesture switches from the device until the
                    // user picks one (an absent row means all enabled)
                    if !self.gestures_edited {
                        let raw = hw.unwrap_or(0);
                        self.gesture_inf =
                            raw & ea9up_core::cfg::HW_GESTURE_INF_OFF == 0;
                        self.gesture_macro =
                            raw & ea9up_core::cfg::HW_GESTURE_MACRO_OFF == 0;
                        self.gesture_identity =
                            raw & ea9up_core::cfg::HW_GESTURE_IDENTITY_OFF == 0;
                    }
                    // pre-migration rows read as focal keys (<4096): the
                    // device still runs firmware without the key migration
                    self.cfg_keys_legacy =
                        names.iter().any(|&(k, _)| k < 4096)
                            || scales.iter().any(|&(k, _)| k < 4096);
                    // the radio follows the device until the user picks one;
                    // an unset row means the firmware default (2)
                    if !self.hw_edited {
                        self.hw_sel = hw.unwrap_or(2);
                    }
                    self.phase = Phase::Idle;
                }
                Msg::NoDevice => {
                    self.reading_cfg = false;
                    self.diag_present = false;
                    self.cfg_ok_at = None;
                    self.version = None;
                    self.phase = Phase::Idle;
                }
                Msg::MultipleDevices => {
                    self.version = None;
                    self.diag_present = false;
                    self.phase = Phase::Idle;
                    self.last_error = Some(t!("multi_device_hint").to_string());
                }
                Msg::ReadProgress(f) => {
                    self.read_progress = f.clamp(0.0, 1.0);
                }
                Msg::Progress(p) => {
                    self.progress = p;
                    self.phase = Phase::Working;
                }
                Msg::ReplugWait => {
                    self.progress = 0.0;
                    self.write_verifying = true;
                    self.phase = Phase::Replug;
                }
                // after the replug, this pass's progress is verification
                Msg::WritePhase => {
                    self.write_pass = true;
                    self.write_verifying = false;
                    self.verifying = false;
                    // restart the bar for the second pass -- the previous
                    // round's 100% must not bleed into this phase's label
                    self.progress = 0.0;
                }
                Msg::FlashDone => {
                    self.progress = 0.0;
                    self.write_pass = false;
                    self.verifying = true;
                    self.phase = Phase::Flashed;
                }
                Msg::VerifiedOk { version } => {
                    self.version = if version == (0, 0, 0) { None } else { Some(version) };
                    self.flash_ok = true;
                    self.progress = 1.0;
                    self.phase = Phase::Idle;
                    self.verifying = false;
                    self.last_error = None;
                }
                Msg::WriteDone { version } => {
                    self.version = if version == (0, 0, 0) { None } else { Some(version) };
                    self.phase = Phase::Idle;
                    self.last_error = None;
                    self.flash_ok = true;
                    self.write_pass = false;
                    // verify passed = flash done: re-read the ring's cfg and
                    // show it in the params bar (overwrite-seed)
                    self.fresh_connect = true;
                    let _ = self.cmd_tx.send(Command::Rescan { table: self.table_hint() });
                }
                Msg::Connected { version, reading } => {
                    self.reading_cfg = reading;
                    self.read_progress = if reading { 0.05 } else { 0.0 };
                    // a boot-transient check can answer 0.0.0 -- never latch
                    // it, or the poll drops to Ping and the table never loads
                    self.version = if version == (0, 0, 0) { None } else { Some(version) };
                }
                Msg::Failed(e) => {
                    self.reading_cfg = false;
                    self.diag_present = false;
                    self.cfg_ok_at = None;
                    self.phase = Phase::Idle;
                    self.write_pass = false;
                    self.write_verifying = false;
                    self.verifying = false;
                    self.last_error = Some(e);
                }
                Msg::Busy => {}
                Msg::DiagDump(bytes) => {
                    self.reading_cfg = false;
                    self.phase = Phase::Idle;
                    let v = self.version.unwrap_or((0, 0, 0));
                    if let Err(e) = save_diag_dump(&bytes, v) {
                        self.last_error = Some(e);
                    }
                }
            }
        }
    }
}

/// Shared async worker: both backends drive the same command handling.
/// `open` yields a fresh protocol handle per call -- on the desktop a new
/// hidapi open, on the web a fresh_handle() (close+reopen, stale reports
/// dropped by the bridge) of the once-authorized device.
pub(crate) type OpenFut<D> = Pin<Box<dyn Future<Output = Result<BootProto<D>>>>>;
pub(crate) type OpenFn<D> = dyn Fn() -> OpenFut<D> + 'static;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn spawn_worker(cmd_rx: mpsc::Receiver<Command>, tx: Sender<Msg>) {
    let open = || -> OpenFut<transport_hid::HidTransport> {
        Box::pin(async { Ok(BootProto::new(transport_hid::open(VID, PID)?)) })
    };
    std::thread::spawn(move || loop {
        let cmd = match cmd_rx.recv() {
            Ok(c) => c,
            Err(_) => break,
        };
        // a panicked worker sends no Msg and the UI hangs on its phase label
        // forever -- convert panics into a visible failure.  This is the
        // ONLY block_on on this thread: nesting block_on inside a running
        // futures_executor LocalPool panics with EnterError.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            block_on(handle_command(cmd, &tx, &open))
        }));
        if outcome.is_err() {
            log::error!("worker panicked while handling a command");
            let _ = tx.send(Msg::Failed(
                "internal error (worker panicked) -- see ea9up.log".to_string(),
            ));
        }
    });
}

/// wasm: drive the same worker as a local task on the browser event loop
#[cfg(target_arch = "wasm32")]
pub(crate) fn spawn_worker_web(
    cmd_rx: mpsc::Receiver<Command>,
    tx: Sender<Msg>,
) {
    let open = || -> OpenFut<ea9up_core::transport_web::WebHidTransport> {
        Box::pin(async {
            let mut t = WEB_DEV
                .with(|d| d.borrow().as_ref().map(|t| t.clone()))
                .ok_or(Error::NoDevice)?;
            if t.fresh_handle().await.is_err() {
                // a physical replug: the cached HIDDevice object is stale,
                // pick the (still authorized) device back up -- no prompt
                t = ea9up_core::transport_web::reacquire(VID as u32, PID as u32).await?;
                WEB_DEV.with(|d| *d.borrow_mut() = Some(t.clone()));
            }
            Ok(BootProto::new(t))
        })
    };
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            let cmd = match cmd_rx.try_recv() {
                Ok(c) => c,
                Err(mpsc::TryRecvError::Empty) => {
                    sleep_ms(50).await;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            };
            // the wasm task cannot catch panics; it just dies to the console
            handle_command(cmd, &tx, &open).await;
        }
    });
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// the once-authorized WebHID device; the worker never prompts -- the
    /// connect happens in a UI gesture (send_cmd_with_connect)
    static WEB_DEV: std::cell::RefCell<Option<ea9up_core::transport_web::WebHidTransport>> =
        std::cell::RefCell::new(None);
    /// WebHID availability (Chromium only, secure context)
    static HID_OK: bool = {
        let nav = js_sys::Reflect::get(&js_sys::global(), &"navigator".into())
            .unwrap_or(wasm_bindgen::JsValue::NULL);
        js_sys::Reflect::has(&nav, &"hid".into()).unwrap_or(false)
    };
}

/// wasm only: run a connect (requestDevice, needs the click's transient
/// activation) before queuing the command; the worker itself never prompts.
#[cfg(target_arch = "wasm32")]
pub(crate) fn send_cmd_with_connect(cmd: Command, cmd_tx: &Sender<Command>, msg_tx: &Sender<Msg>) {
    let msg_tx = msg_tx.clone();
    let cmd_tx = cmd_tx.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let have = WEB_DEV.with(|d| d.borrow().is_some());
        log::info!("send_cmd_with_connect: device cached = {have}");
        if !have {
            match ea9up_core::transport_web::request_connect(VID as u32, PID as u32).await {
                Ok(t) => WEB_DEV.with(|d| *d.borrow_mut() = Some(t)),
                Err(Error::NoDevice) => {
                    let _ = msg_tx.send(Msg::NoDevice);
                    return;
                }
                Err(e) => {
                    let _ = msg_tx.send(Msg::Failed(e.to_string()));
                    return;
                }
            }
        }
        let _ = cmd_tx.send(cmd);
    });
}

async fn sleep_ms(ms: u64) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::sleep(Duration::from_millis(ms));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let p = js_sys::Promise::new(&mut |res: js_sys::Function, _rej: js_sys::Function| {
            web_sys::window()
                .expect("no window")
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    &res,
                    ms as i32,
                )
                .expect("setTimeout failed");
        });
        wasm_bindgen_futures::JsFuture::from(p).await.ok();
    }
}

async fn handle_command<D: Transport + 'static>(
    cmd: Command,
    tx: &Sender<Msg>,
    open: &OpenFn<D>,
) {
    let report = |tx: &Sender<Msg>, e: &Error| {
        let _ = tx.send(Msg::Failed(e.to_string()));
    };
    match cmd {
        Command::Ping => match open().await {
            Err(Error::NoDevice) => {
                let _ = tx.send(Msg::NoDevice);
            }
            Err(Error::MultipleDevices(_)) => {
                let _ = tx.send(Msg::MultipleDevices);
            }
            Err(e) => report(tx, &e),
            Ok(mut p) => {
                // a dead/half-unplugged device keeps the handle open but
                // never replies -- the default 5 s timeout would stall
                // each poll that long, so ping with 1 s and treat any
                // no-answer as gone
                p.set_timeout(1000);
                match p.check().await {
                    Ok(version) => {
                        let _ = tx.send(Msg::Connected { version, reading: false });
                    }
                    Err(e) => {
                        log::warn!("ping failed, treating as disconnected: {e}");
                        let _ = tx.send(Msg::NoDevice);
                    }
                }
            }
        },
        Command::Rescan { table } => match open().await {
            Err(Error::NoDevice) => {
                let _ = tx.send(Msg::NoDevice);
            }
            Err(Error::MultipleDevices(_)) => {
                let _ = tx.send(Msg::MultipleDevices);
            }
            Err(e) => report(tx, &e),
            // version + cfg only: the app-image dump read_device does
            // costs ~25 s over HID, which would stall every auto-poll
            Ok(mut p) => {
                let version = match p.check().await {
                    Ok(v) => v,
                    // just-replugged device can drop USB once more; the
                    // next auto-poll rescans -- never show it as an error
                    Err(e) if hid_disconnect(&e) => {
                        log::warn!("rescan: disconnect-class error: {e}");
                        let _ = tx.send(Msg::NoDevice);
                        return;
                    }
                    Err(e) => {
                        report(tx, &e);
                        return;
                    }
                };
                if version == (0, 0, 0) {
                    log::warn!("rescan: version 0.0.0 -- app image missing/invalid or desynced reply");
                    let _ = tx.send(Msg::NoDevice);
                    return;
                }
                // phase 1: connected -- tell the UI before the slow reads
                let _ = tx.send(Msg::Connected { version, reading: true });
                let _ = tx.send(Msg::ReadProgress(0.05));
                // one 64 B read: the tally row stays 0xFF unless a debug
                // build has written its trail here.  Require a plausible
                // tally (build stamp 0xB1....., LE word 3) or an aligned
                // mark word (code byte 0xB0..=0xBB) -- stray non-0xFF data
                // from a desynced reply must not light the button.
                let diag = match p.read_at(ea9up_core::consts::DIAG_TALLY_BASE).await {
                    Ok(page) => {
                        page.get(3) == Some(&0xB1)
                            || page.chunks_exact(4).any(|w| (0xB0..=0xBB).contains(&w[0]))
                    }
                    Err(e) => {
                        log::warn!("diag probe failed, ignored: {e}");
                        false
                    }
                };
                // the slot table comes from the local image's locate()
                // when available; otherwise scan the flash window
                // structurally (short chunked reads only)
                let slot_focals = match table {
                    TableHint::Addr(addr) => {
                        let _ = tx.send(Msg::ReadProgress(0.1));
                        match p.dump(addr, ea9up_core::lens_table::ENTRY_LEN * 27).await {
                            Ok(t) => match ea9up_core::lens_table::table_focals(&t) {
                                Ok(sf) => Some(sf),
                                Err(e) => {
                                    log::warn!("lens table read implausible, ignored: {e}");
                                    None
                                }
                            },
                            Err(e) => {
                                log::warn!("lens table dump failed, ignored: {e}");
                                None
                            }
                        }
                    }
                    TableHint::Scan => {
                        let mut win = Vec::new();
                        for k in 0..4u32 {
                            match p.dump(ea9up_core::consts::APP_BASE + k * 16384, 16384).await {
                                Ok(c) => {
                                    win.extend_from_slice(&c);
                                    let _ = tx.send(Msg::ReadProgress(0.1 + 0.1 * k as f32));
                                }
                                Err(e) => {
                                    log::warn!("table scan chunk {k} failed: {e}");
                                    break;
                                }
                            }
                        }
                        match ea9up_core::lens_table::scan(&win) {
                            Ok(sf) => Some(sf),
                            Err(e) => {
                                log::warn!("lens table scan failed: {e}");
                                None
                            }
                        }
                    }
                    TableHint::Skip => None,
                };
                let _ = tx.send(Msg::ReadProgress(0.95));
                match dump_cfg_region(&mut p).await
                    .map(|cfg| (version, cfg))
                {
                    Ok((version, cfg)) => {
                        let names = ea9up_core::cfg::decode_names(&cfg);
                        let scales = ea9up_core::cfg::decode_scales(&cfg);
                        log::info!(
                            "connected: firmware {}.{}.{} -- cfg read: {} name(s) {:?}, {} scale(s) {:?}",
                            version.0, version.1, version.2,
                            names.len(), names,
                            scales.len(), scales,
                        );
                        let region = ea9up_core::cfg::decode_region(&cfg);
                        let _ = tx.send(Msg::Params {
                            version,
                            lens: region
                                .iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_LENS)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::U32(i) => Some(*i as u8),
                                    _ => None,
                                }),
                            journal: region
                                .iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_CALRES)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::Journal(j) => Some(j.clone()),
                                    _ => None,
                                }),
                            sweep: region
                                .iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_CAL)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::Pair(v1, v2) => {
                                        Some(ea9up_core::cfg::decode_cal_sweep(*v1, *v2))
                                    }
                                    _ => None,
                                }),
                            names,
                            scales,
                            slot_focals,
                            diag,
                            hw: ea9up_core::cfg::decode_region(&cfg)
                                .into_iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_HW)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::U32(i) => Some(i),
                                    _ => None,
                                }),
                        });
                    }
                    Err(e) if hid_disconnect(&e) => {
                        let _ = tx.send(Msg::NoDevice);
                    }
                    Err(e) => report(tx, &e),
                }
            }
        },
        Command::DumpDiag => match open().await {
            Err(Error::NoDevice) => {
                let _ = tx.send(Msg::NoDevice);
            }
            Err(Error::MultipleDevices(_)) => {
                let _ = tx.send(Msg::MultipleDevices);
            }
            Err(e) => report(tx, &e),
            Ok(mut p) => {
                p.set_timeout(1000);
                let _ = tx.send(Msg::ReadProgress(0.1));
                match p
                    .dump(ea9up_core::consts::DIAG_BASE, ea9up_core::consts::DIAG_DUMP_LEN)
                    .await
                {
                    Ok(bytes) => {
                        let _ = tx.send(Msg::ReadProgress(1.0));
                        let _ = tx.send(Msg::DiagDump(bytes));
                    }
                    Err(e) => report(tx, &e),
                }
            }
        },
        Command::FlashAndWrite { path, manifest, changes, image, sidecar, manifest_bytes, stock } => {
            log::info!("flash command received (image {} bytes, sidecar {}, manifest {}, stock {})",
                image.as_ref().map(|(_, b)| b.len()).unwrap_or(0),
                sidecar.is_some(),
                manifest_bytes.is_some(),
                stock);
            let _ = tx.send(Msg::Busy);
            // patch ONCE; both passes must see the patched image or the
            // write pass would re-flash the raw file over the patches
            let patched = if stock {
                // STOCK: the modded lens table does not exist there, so
                // patching is impossible -- garbage-guard only, and the
                // bytes go to the flash untouched (cli --raw's checks)
                match &image {
                    Some((name, bytes)) => {
                        ea9up_core::pseudo::validate_stock_app(bytes)
                            .map(|_| bytes.clone())
                            .map_err(|e| { log::warn!("web stock image {name}: {e}"); e })
                    }
                    None => {
                        let bytes = std::fs::read(&path).map_err(Error::from);
                        bytes.and_then(|b| {
                            ea9up_core::pseudo::validate_stock_app(&b).map(|_| b)
                        })
                    }
                }
            } else {
                match &image {
                    Some((name, bytes)) => patched_image_bytes(bytes, sidecar.as_ref())
                        .map_err(|e| { log::warn!("web image {name}: {e}"); e }),
                    None => patched_image(&path),
                }
            };
            match patched {
                Err(e) => report(tx, &e),
                Ok(patched) => {
                    if let Err(e) = do_flash(&patched, &path, image.as_ref().map(|(_, b)| b.as_slice()), manifest.as_deref(), manifest_bytes.as_ref(), stock, tx, open).await {
                        report(tx, &e);
                        return;
                    }
                    // the freshly flashed image is the installed one
                    // now, so the write pass matches; nothing to write
                    // -> one pass only
                    if !changes.is_empty() {
                        if let Err(e) = do_write(&patched, changes, tx, open).await {
                            report(tx, &e);
                        }
                    }
                }
            }
        }
    }
}

async fn dump_cfg_region<D: Transport>(p: &mut BootProto<D>) -> Result<[u8; 4096]> {
    let mut cfg = [0xFF; 4096];
    cfg.copy_from_slice(&p.dump(ea9up_core::consts::CFG_BASE, ea9up_core::consts::CFG_LEN as usize).await?);
    Ok(cfg)
}


/// The image as it must reach the flash: sidecar names/focals/dial stops
/// applied in place.  hash and locate() run on the RAW image -- a patched
/// image would never relocate its own table.
fn patched_image(path: &std::path::Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    let is_pseudo = bytes.len() == ea9up_core::consts::APP_MAX + 4096;
    let hash = sha256(&bytes);
    let mut patched = bytes.clone();
    if !is_pseudo {
        // structure before bytes: garbage must never reach the flash
        ea9up_core::pseudo::validate_app(&patched)?;
        let sidecar_path = path.with_file_name("ea9up.json");
        if let Some(sc) = Sidecar::load(&sidecar_path)? {
            let off = lens_table::locate(&patched)?;
            if sc.can_apply(&hash, &patched) {
                // apply validates the dial codes itself: no duplicate AV
                // reaches the flash even from a hand-edited sidecar
                sc.apply(&mut patched, off)?;
            } else {
                return Err(Error::Refused(format!(
                    "sidecar {} does not match this image (hash/schema drift) -- save the names again to rebuild it before flashing",
                    sidecar_path.display()
                )));
            }
        }
    }
    Ok(patched)
}

/// web: same patching from in-memory bytes; the sidecar comes from the
/// table rows (wasm has no disk), and must match the picked image's hash
/// exactly like the native disk sidecar does.
fn patched_image_bytes(bytes: &[u8], sc: Option<&Sidecar>) -> Result<Vec<u8>> {
    let is_pseudo = bytes.len() == ea9up_core::consts::APP_MAX + 4096;
    let mut patched = bytes.to_vec();
    if !is_pseudo {
        // structure before bytes: garbage must never reach the flash
        ea9up_core::pseudo::validate_app(&patched)?;
        if let Some(sc) = sc {
            let hash = sha256(bytes);
            let off = lens_table::locate(&patched)?;
            if !sc.can_apply(&hash, bytes) {
                return Err(Error::Refused(
                    "sidecar does not match this image (hash/schema drift) -- edit the table again before flashing".into(),
                ));
            }
            sc.apply(&mut patched, off)?;
        }
    }
    Ok(patched)
}

/// device flash address of the lens table: locate() it in the RAW image
/// (patching happens in place, so the offset is the same on device)
fn table_addr(image_path: &std::path::Path) -> Option<u32> {
    let bytes = std::fs::read(image_path).ok()?;
    let off = ea9up_core::lens_table::locate(&bytes).ok()?;
    Some(ea9up_core::consts::APP_BASE + off as u32)
}

async fn do_flash<D: Transport + 'static>(
    patched: &[u8],
    raw_path: &std::path::Path,
    // web: the picked image BEFORE sidecar patching -- the manifest hash is
    // bound to the raw bytes, so patching must not feed the hash check
    web_raw: Option<&[u8]>,
    manifest_path: Option<&std::path::Path>,
    // web: (name, json bytes); native: read from `manifest_path`
    manifest_bytes: Option<&(String, Vec<u8>)>,
    // a stock Techart image: the verify pass compares strictly (the LOG
    // window tolerance is for the debug image's own trail)
    stock: bool,
    tx: &Sender<Msg>,
    open: &OpenFn<D>,
) -> Result<()> {
    // Read-only phase on its own handle: CHECK only.  The big installed-app
    // dump is gone (it wedges the bootloader, 2026-12-10), and START+stream
    // must run on a freshly opened handle -- any READ before START on the
    // same handle desyncs the stream and garbage lands in flash.
    let installed = {
        let mut p = open().await?;
        log::info!("flash: handle opened");
        let v = p.check().await?;
        log::info!("flash: installed firmware {}.{}", v.0, v.1);
        v
    };
    let manifest = match (web_raw, manifest_path, manifest_bytes) {
        // web first: a picked manifest always carries bytes (its "path" is
        // just the display name, there is no disk to read)
        (Some(raw), _, Some((_, mb))) => {
            let text = String::from_utf8(mb.clone())
                .map_err(|_| Error::BadImage("manifest json is not UTF-8".into()))?;
            let m = ea9up_core::pseudo::Manifest::from_bytes(&text)?;
            m.verify_hash_bytes(raw)?;
            Some(m)
        }
        (None, Some(mp), None) => {
            let m = ea9up_core::pseudo::Manifest::load(mp)?;
            m.verify_hash(raw_path)?;
            Some(m)
        }
        _ => None,
    };
    // GUI flash requires a manifest: it carries the START version triplet.
    let version = ea9up_core::pseudo::start_version(manifest.as_ref(), installed, false)?;
    // Stream the full app span padded with 0xFF (the erase follows the
    // written bytes, see cli cmd_flash) and verify the same padded image.
    let app_span = (ea9up_core::consts::CFG_BASE - ea9up_core::consts::APP_BASE) as usize;
    let image = if patched.len() < app_span {
        padded(patched)
    } else {
        patched.to_vec()
    };
    {
        // fresh handle for START+stream (see the read phase above)
        let mut p = open().await?;
        let progress_tx = tx.clone();
        p.set_progress(Some(Box::new(move |f| {
            let _ = progress_tx.send(Msg::Progress(f));
        })));
        p.start(version).await?;
        p.stream(&image).await?;
    }
    log::info!("flash: stream done, waiting for replug to verify");
    let _ = tx.send(Msg::FlashDone);
    let version = verify_after_replug(open, &|p| {
        let image = image.clone();
        let tx = tx.clone();
        Box::pin(async move {
            pipeline::verify_stream(p, &image, &|f| {
                let _ = tx.send(Msg::Progress(f));
            }, stock)
            .await
        })
    })
    .await?;
    let _ = tx.send(Msg::VerifiedOk { version });
    Ok(())
}

async fn do_write<D: Transport + 'static>(
    app: &[u8],
    changes: Vec<CfgChange>,
    tx: &Sender<Msg>,
    open: &OpenFn<D>,
) -> Result<()> {
    let _ = tx.send(Msg::WritePhase);
    // native: the recovery bundle lands on disk before START; web writes
    // directly (the recovery download step is hidden)
    #[cfg(not(target_arch = "wasm32"))]
    let bundle_dir = {
        let dir = std::env::temp_dir().join("ea9up-recovery");
        std::fs::create_dir_all(&dir)?;
        dir
    };
    #[cfg(target_arch = "wasm32")]
    let bundle_dir = std::path::PathBuf::new(); // unused by the bare path
    let expected: Vec<(u32, CfgValue)>;
    // removed journal keys are verified by absence: a blank CALR row
    // decodes to no record, so the positive record list cannot see it
    let absent: Vec<u16>;
    {
        let mut p = open().await?;
        // Safe read: the big app-region dump of read_device wedges the
        // device into fabricated-reply mode; version from CHECK, cfg from a
        // short dump, app assumed = the image just flashed (the GUI write
        // always follows do_flash of this same image)
        let version = p.check().await?;
        let st = pipeline::DeviceState {
            version,
            app: padded(app),
            cfg: pipeline::dump_cfg(&mut p).await?,
        };
        let new_cfg = pipeline::apply_changes(&st, &changes)?;
        expected = ea9up_core::cfg::decode_region(&new_cfg)
            .into_iter()
            .map(|(t, v, _)| (t, v))
            .collect();
        absent = changes
            .iter()
            .filter_map(|c| match c {
                CfgChange::RemoveExitPupil { av } => Some(*av),
                _ => None,
            })
            .collect();
        // CRITICAL: START+stream must run on a freshly opened handle --
        // any READ on the handle before START desyncs the stream and
        // garbage lands in flash (observed 2026-12-10)
        drop(p);
        let mut p = open().await?;
        {
            let progress_tx = tx.clone();
            p.set_progress(Some(Box::new(move |f| {
                let _ = progress_tx.send(Msg::Progress(f));
            })));
            #[cfg(not(target_arch = "wasm32"))]
            pipeline::write_params(&mut p, &st, app, &new_cfg, &bundle_dir).await?;
            #[cfg(target_arch = "wasm32")]
            pipeline::write_params_bare(&mut p, &st, app, &new_cfg).await?;
        }
    }
    let _ = tx.send(Msg::ReplugWait);
    let expected_app = padded(app);
    let version = verify_after_replug(open, &|p| {
        let expected_app = expected_app.clone();
        let expected = expected.clone();
        let absent = absent.clone();
        let tx = tx.clone();
        Box::pin(async move {
            pipeline::verify_write(
                p,
                &expected_app,
                &expected,
                &absent,
                true,
                &|f| {
                    let _ = tx.send(Msg::Progress(f));
                },
            )
            .await
        })
    })
    .await?;
    let _ = tx.send(Msg::WriteDone { version });
    Ok(())
}

/// After replug the adapter may enumerate before its app firmware is ready
/// to answer (slowest on Windows); one failed verify then is not a bad
/// flash.  Retry Timeouts, reopening each time to resync the reply stream.
type VerifyFut<'a> = Pin<Box<dyn Future<Output = Result<()>> + 'a>>;

async fn verify_after_replug<D: Transport + 'static>(
    open: &OpenFn<D>,
    verify: &dyn for<'a> Fn(&'a mut BootProto<D>) -> VerifyFut<'a>,
) -> Result<(u8, u8, u8)> {
    let mut p = wait_replug(open).await?;
    let mut last = Error::Timeout;
    for i in 0..5 {
        match verify(&mut p).await {
            Ok(()) => match p.check().await {
                Ok(v) => return Ok(v),
                Err(e) if matches!(e, Error::Timeout) || hid_disconnect(&e) => {
                    log::warn!("verify attempt {} failed (transient): {e}", i + 1);
                    last = e;
                }
                Err(e) => return Err(e),
            },
            Err(e) if matches!(e, Error::Timeout) || hid_disconnect(&e) => {
                log::warn!("verify attempt {} failed (transient): {e}", i + 1);
                last = e;
            }
            Err(e) => return Err(e),
        }
        sleep_ms(2000).await;
        if let Ok(np) = open().await {
            p = np;
        }
    }
    Err(last)
}

async fn wait_replug<D: Transport + 'static>(open: &OpenFn<D>) -> Result<BootProto<D>> {
    // require the device to vanish first: an open that succeeds right away
    // may still be the boot transient whose reads are garbage
    let mut disconnected = false;
    for _ in 0..240 {
        match open().await {
            Ok(p) if disconnected => {
                log::info!("replug: device is back");
                sleep_ms(transport_hid::replug_settle().as_millis() as u64).await;
                return Ok(p);
            }
            Ok(_) => sleep_ms(1000).await,
            Err(Error::NoDevice) => {
                if !disconnected {
                    log::info!("replug: waiting for the device to come back");
                }
                disconnected = true;
                sleep_ms(1000).await;
            }
            // during enumeration the node is briefly root-owned before the
            // udev rule applies -- wait for the rule, don't fail the flash
            Err(Error::Permission) => sleep_ms(1000).await,
            Err(e) => return Err(e),
        }
    }
    Err(Error::Timeout)
}

/// hidapi disconnect/poll errors surface as Protocol -- a device that just
/// (re)enumerated may drop USB once more while its app firmware boots; the
/// next poll picks it back up, so these are transient.  Wordings differ per
/// OS/hidapi version ("disconnect" Linux, "device is not connected"/
/// "removed" Windows, "unplugged" macOS), so match broadly and caseless.
fn hid_disconnect(e: &Error) -> bool {
    let Error::Protocol(m) = e else { return false };
    let s = m.to_lowercase();
    ["disconnect", "not connected", "removed", "unplugged", "poll error", "no such device"]
        .iter()
        .any(|k| s.contains(k))
}

fn padded(app: &[u8]) -> Vec<u8> {
    // compose() pads with 0xFF -- verification must expect the same
    let mut v = app.to_vec();
    v.resize((ea9up_core::consts::CFG_BASE - ea9up_core::consts::APP_BASE) as usize, 0xFF);
    v
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

impl eframe::App for App {
    // eframe default is a hardcoded dark gray; follow the active theme instead
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = if self.dark { DARK_BG } else { LIGHT_BG };
        c.to_normalized_gamma_f32()
    }
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // closing mid-write loses the verification step -- cancel the close
        // while any device operation is running
        if ctx.input(|i| i.viewport().close_requested()) && self.locked() {
            self.last_error = Some(t!("close_while_busy").to_string());
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let picked_m = self.web_manifest_slot.borrow_mut().take();
        if let Some((name, bytes)) = picked_m {
            log::info!("manifest loaded in memory: {name}");
            self.manifest_path = Some(PathBuf::from(&name));
            self.web_manifest = Some((name, bytes));
        }
        let picked = self.web_image_slot.borrow_mut().take();
        if let Some((name, bytes)) = picked {
            log::info!("image loaded in memory: {name} ({} bytes)", bytes.len());
            self.image_path = Some(PathBuf::from(&name));
            self.sidecar_path = Some(PathBuf::from("ea9up.json"));
            self.web_image = Some((name, bytes));
            self.load_sidecar();
        }
        let lens_load_res = self.lens_load_slot.borrow_mut().take();
        if let Some(res) = lens_load_res {
            match res {
                Ok(n) => log::info!("lens.json override loaded: {n} entries"),
                Err(e) => {
                    log::warn!("lens db fallback to builtin: {e}");
                    self.lens_note = Some(t!("lens_fallback").to_string());
                }
            }
            self.lens_list = lens_db::lenses();
        }
        #[cfg(target_arch = "wasm32")]
        self.poll_firmware_slots();
        #[cfg(target_arch = "wasm32")]
        if let Some(ok) = self.debug_probe_slot.borrow_mut().take() {
            self.debug_ok = ok;
        }
        self.try_msg();
        // auto-poll: once a second while idle.  Disconnected -> Rescan (full
        // config read); connected -> Ping (version only, keeps the table
        // editable and still notices an unplug).
        if matches!(self.phase, Phase::Idle) && now_ms() >= self.poll_at
        {
            self.poll_at = now_ms() + 1000.0;
            if self.version.is_none() {
                self.fresh_connect = true;
                let _ = self.cmd_tx.send(Command::Rescan { table: self.table_hint() });
            } else {
                let _ = self.cmd_tx.send(Command::Ping);
            }
            ctx.request_repaint_after(Duration::from_millis(1100));
        }
        // the About button and the About window live in different closures;
        // this flag carries "the click that opened it" between them
        let mut about_just_opened = false;
        if !matches!(self.phase, Phase::Idle) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // the indeterminate reading bar animates only across repaints
        if self.reading_cfg {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t!("app_title")).size(17.0_f32).strong());
                ui.label(
                    egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .size(17.0_f32)
                        .weak(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut just_opened = false;
                    if ui.button(t!("about")).clicked() {
                        self.show_about = !self.show_about;
                        // the same click must not count as an outside click
                        just_opened = self.show_about;
                    }
                    about_just_opened = just_opened;
                    if ui
                        .button(if self.dark { t!("light_mode") } else { t!("dark_mode") })
                        .clicked()
                    {
                        self.dark = !self.dark;
                        ctx.set_visuals(visuals(self.dark));
                        log::info!("theme -> {}", if self.dark { "dark" } else { "light" });
                    }
                    if ui.button(if self.lang_zh { "English" } else { "中文" }).clicked() {
                        self.lang_zh = !self.lang_zh;
                        rust_i18n::set_locale(if self.lang_zh { "zh" } else { "en" });
                        log::info!("language -> {}", if self.lang_zh { "zh" } else { "en" });
                    }
                });
            });
        });

        if self.show_about {
            let win = egui::Window::new(t!("about"))
                .anchor(egui::Align2::CENTER_CENTER, [0.0_f32, 0.0_f32])
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    let want = self.dark; // dark card -> light glyph
                    let tex = match &self.logo_tex {
                        Some((d, t)) if *d == want => t.clone(),
                        _ => {
                            let t = ctx.load_texture(
                                "logo",
                                logo_image(want),
                                egui::TextureOptions::LINEAR,
                            );
                            self.logo_tex = Some((want, t.clone()));
                            t
                        }
                    };
                    ui.add(egui::Image::new(&tex).max_size(egui::vec2(64.0_f32, 64.0_f32)));
                    ui.label(egui::RichText::new(t!("app_title")).size(16.0_f32).strong());
                    ui.label(
                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(16.0_f32)
                            .weak(),
                    );
                    ui.label(concat!("v", env!("CARGO_PKG_VERSION")));
                    ui.add_space(4.0_f32);
                    ui.label("玛特大叔");
                    ui.hyperlink_to("https://github.com/unclemate", "https://github.com/unclemate");
                });
            // click outside the window closes it
            let clicked = ctx.input(|i| i.pointer.any_click());
            let pos = ctx.input(|i| i.pointer.interact_pos());
            let outside = win
                .map(|w| pos.map(|p| w.response.rect.contains(p)) != Some(true))
                .unwrap_or(false);
            if clicked && outside && !about_just_opened {
                self.show_about = false;
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.presets_window(ctx);

        egui::CentralPanel::default().frame(egui::Frame::none().outer_margin(16.0_f32).fill(ctx.style().visuals.panel_fill)).show(ctx, |ui| {
            // no ScrollArea: it culls off-viewport layout, so min_rect would
            // under-measure and the auto-fit below would clip the bottom.
            // The content is fixed-height; the window resizes to fit it.
            // Width: a child UI's min_rect bounds only what it drew, so
            // the sections drawn in one report their widest row.
            let mut measurer = ui.new_child(
                egui::UiBuilder::new().max_rect(ui.available_rect_before_wrap()),
            );
            self.device_section(&mut measurer);
            measurer.add_space(16.0);
            self.params_section(&mut measurer);
            measurer.add_space(16.0);
            self.flash_section(&mut measurer, ctx);
            // the cursor measurement includes the top margin, so the
            // auto-fit below adds only the bottom margin
            self.content_h = measurer.cursor().top();
            self.content_w = measurer.min_rect().width();
        });
        // auto-fit the window to the content: the cursor measurement
        // includes the top margin, so add only the bottom margin.  A small
        // dead-band keeps the loop from oscillating; setting InnerSize
        // re-lays out and converges.  (web: the canvas fills the viewport,
        // InnerSize is not implemented there)
        let want_w = (self.content_w + 32.0_f32).round();
        let want = (self.content_h + 16.0_f32).round();
        #[cfg(not(target_arch = "wasm32"))]
        if self.content_h > 0.0 {
            let (cur_w, cur_h) = ctx.input(|i| (i.screen_rect.width(), i.screen_rect.height()));
            if (cur_w - want_w).abs() > 2.0 || (cur_h - want).abs() > 2.0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    want_w, want,
                )));
            }
        }
        #[cfg(target_arch = "wasm32")]
        if self.content_h > 0.0 {
            // web: shrink the canvas CSS height to the content so the
            // ResizeObserver re-fits the GL buffer (mirrors the desktop
            // InnerSize auto-fit loop)
            if let Some(canvas) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("ea9up-canvas"))
            {
                let h = format!("{want}px");
                let cur = canvas.get_attribute("style").unwrap_or_default();
                if !cur.contains(&h) {
                    let _ = canvas.set_attribute(
                        "style",
                        &format!("width:100%;height:{h};display:block;outline:none;"),
                    );
                }
            }
        }
    }
}

/// Save the raw diag trail: wasm triggers a browser download, native opens
/// a save dialog.
fn save_diag_dump(bytes: &[u8], version: (u8, u8, u8)) -> std::result::Result<(), String> {
    let name = format!("ea9-diag-{}.{}.{}.bin", version.0, version.1, version.2);
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let arr = js_sys::Uint8Array::from(bytes);
        let seq = js_sys::Array::new();
        seq.push(&arr);
        let _ = web_sys::Blob::new_with_u8_array_sequence(&seq).ok().and_then(|blob| {
            let url = web_sys::Url::create_object_url_with_blob(&blob).ok()?;
            let doc = web_sys::window()?.document()?;
            let a = doc.create_element("a").ok()?;
            a.set_attribute("href", &url).ok()?;
            a.set_attribute("download", &name).ok()?;
            a.dyn_into::<web_sys::HtmlElement>().ok()?.click();
            web_sys::Url::revoke_object_url(&url).ok()?;
            Some(())
        });
        // the click() above has no return value -- reaching here means the
        // download was dispatched; the Err path only covers DOM failures
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        match rfd::FileDialog::new().set_file_name(&name).save_file() {
            None => Ok(()), // user cancelled
            Some(p) => std::fs::write(p, bytes)
                .map_err(|e| format!("diag dump save failed: {e}")),
        }
    }
}

impl App {
    fn device_section(&mut self, ui: &mut egui::Ui) {
        let dark = self.dark;
        card(ui, dark, |ui| {
            ui.label(egui::RichText::new(t!("device").to_uppercase()).small().weak());
            ui.horizontal(|ui| {
                match (self.version, &self.phase) {
                    (Some(v), _) => {
                        ui.label(egui::RichText::new(format!("● {}", t!("connected"))).color(status_ok(dark)));
                        ui.label(format!("{} {}.{}.{}", t!("firmware"), v.0, v.1, v.2));
                    }
                    (None, Phase::Idle) => {
                        ui.label(egui::RichText::new(format!("● {}", t!("no_device"))).color(status_err(dark)));
                    }
                    (None, _) => {
                        ui.label(t!("busy_checking"));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled(!self.locked(), egui::Button::new(t!("rescan")))
                        .clicked()
                        .then(|| {
                            log::info!("rescan requested");
                            let cmd = Command::Rescan { table: self.table_hint() };
                            #[cfg(target_arch = "wasm32")]
                            send_cmd_with_connect(cmd, &self.cmd_tx, &self.msg_tx);
                            #[cfg(not(target_arch = "wasm32"))]
                            self.cmd_tx.send(cmd).ok();
                        });
                    if self.diag_present {
                        ui.add_enabled(!self.locked(), egui::Button::new(t!("diag_download")))
                            .clicked()
                            .then(|| {
                                log::info!("diag dump requested");
                                // busy for the ~2 s dump: no re-click, no
                                // flash/rescan queued mid-read
                                self.phase = Phase::Working;
                                self.reading_cfg = true;
                                let cmd = Command::DumpDiag;
                                #[cfg(target_arch = "wasm32")]
                                send_cmd_with_connect(cmd, &self.cmd_tx, &self.msg_tx);
                                #[cfg(not(target_arch = "wasm32"))]
                                self.cmd_tx.send(cmd).ok();
                            });
                    }
                });
            });
            if self.version.is_none() && matches!(self.phase, Phase::Idle) {
                ui.label(egui::RichText::new(t!("no_device_hint")).weak());
            }
            if self.reading_cfg {
                ui.label(egui::RichText::new(t!("reading_cfg")).weak());
                ui.add(
                    egui::ProgressBar::new(self.read_progress)
                        .desired_height(4.0)
                        .fill(ACCENT),
                );
            } else if self
                .cfg_ok_at
                .map(|t| now_ms() - t < 3000.0)
                .unwrap_or(false)
            {
                ui.label(
                    egui::RichText::new(t!("cfg_read_ok"))
                        .weak()
                        .color(status_ok(self.dark)),
                );
            } else {
                ui.label(egui::RichText::new(t!("camera_warning")).weak());
            }
        });
    }

    fn flash_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let dark = self.dark;
        card(ui, dark, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t!("flash_section").to_uppercase()).small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.flash_button(ui);
                });
            });
            #[cfg(target_arch = "wasm32")]
            {
                let mut sel = self.firmware_sel;
                let mut dbg_new;
                {
                    let entries = &self.firmware_entries;
                    // DEBUG checked: the list narrows to firmwares that
                    // ship a debug image (firmware_list_for)
                    let any_debug =
                        entries.iter().any(|e| e.debug_image.is_some());
                    let (listed, sel_new) =
                        firmware_list_for(entries, sel, self.debug_sel);
                    sel = sel_new;
                    let current = if let Some(e) = entries.get(sel) {
                        e.label.clone()
                    } else if self.firmware_error.is_some() {
                        t!("firmware_list_failed").to_string()
                    } else {
                        t!("firmware_loading_list").to_string()
                    };
                    let enabled =
                        !self.locked() && !self.firmware_loading && !entries.is_empty();
                    // the checkbox enables whenever some firmware ships a
                    // debug image; the selected entry's own debug manifest
                    // is probed by select_firmware before the flash is
                    // allowed
                    dbg_new = self.debug_sel;
                    ui.horizontal(|ui| {
                        ui.label(t!("firmware_select"));
                        ui.add_enabled_ui(enabled, |ui| {
                            // The id changes with the DEBUG toggle: an egui
                            // popup area keeps the size it was last rendered
                            // at, and a 2-row filtered popup must not clip
                            // the unfiltered list (2026-12-27 field report:
                            // the dropdown stayed 2 rows tall after
                            // unchecking).
                            egui::ComboBox::from_id_source((
                                "firmware_select",
                                self.debug_sel,
                            ))
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    for &i in &listed {
                                        ui.selectable_value(
                                            &mut sel,
                                            i,
                                            &entries[i].label,
                                        );
                                    }
                                });
                        });
                        ui.add_enabled(
                            enabled && any_debug,
                            egui::Checkbox::new(&mut dbg_new, t!("debug_fw")),
                        );
                    });
                }
                if self
                    .firmware_entries
                    .get(sel)
                    .map(|e| e.stock)
                    .unwrap_or(false)
                {
                    ui.label(t!("stock_flash_hint").to_string());
                }
                let mut sel_changed = sel != self.firmware_sel;
                if sel_changed {
                    // switching firmware resets the checkbox to the new
                    // entry's availability
                    self.debug_sel = self.firmware_entries
                        .get(sel)
                        .is_some_and(|e| e.debug_image.is_some()) && dbg_new;
                } else if dbg_new != self.debug_sel {
                    self.debug_sel = dbg_new;
                    sel_changed = true;
                }
                if sel_changed {
                    self.select_firmware(sel);
                }
                if self.firmware_loading {
                    ui.label(egui::RichText::new(t!("firmware_loading_file")).weak().small());
                } else if let Some(e) = &self.firmware_error {
                    let prefix = if self.firmware_entries.is_empty() {
                        t!("firmware_list_failed")
                    } else {
                        t!("firmware_download_failed")
                    };
                    ui.colored_label(status_err(self.dark), format!("{}: {}", prefix, e));
                } else if let (Some(ip), Some(mp)) =
                    (self.image_path.as_ref(), self.manifest_path.as_ref())
                {
                    let name = |p: &PathBuf| {
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| p.display().to_string())
                    };
                    ui.label(
                        egui::RichText::new(format!("{}  +  {}", name(ip), name(mp)))
                            .weak()
                            .small(),
                    );
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.locked(), egui::Button::new(t!("browse"))).clicked() {
                        if let Some(p) = pick_file("bin", &["bin"]) {
                            log::info!("image picked: {}", p.display());
                            self.image_path = Some(p.clone());
                            self.sidecar_path = Some(p.with_file_name("ea9up.json"));
                            // derive manifest from image name: ea9-<ver>-release.bin -> ea9-<ver>-manifest.json
                            let manifest = p.file_name().and_then(|n| n.to_str()).and_then(|n| {
                                n.strip_suffix("-release.bin")
                                    .map(|v| p.with_file_name(format!("{v}-manifest.json")))
                            })
                            .filter(|m| m.exists())
                            .or_else(|| {
                                let m = p.with_file_name("manifest.json");
                                m.exists().then_some(m)
                            });
                            self.manifest_path = manifest;
                            self.load_sidecar();
                        }
                    }
                    let label = match self.image_path.as_ref() {
                        Some(p) => egui::RichText::new(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())),
                        None => egui::RichText::new("(.bin)").weak(),
                    };
                    ui.label(label);
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.locked(), egui::Button::new(t!("pick_manifest")))
                        .clicked()
                    {
                        if let Some(p) = pick_file("json", &["json"]) {
                            log::info!("manifest picked: {}", p.display());
                            self.manifest_path = Some(p);
                        }
                    }
                    let label = match self.manifest_path.as_ref() {
                        Some(p) => egui::RichText::new(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())),
                        None => egui::RichText::new(t!("no_manifest")).weak(),
                    };
                    ui.label(label);
                });
                if self.manifest_path.is_none() {
                    ui.label(egui::RichText::new(t!("manifest_hint")).weak().small());
                }
            }
            match self.phase {
                Phase::Working | Phase::Replug | Phase::Flashed => {
                    // bar from the first moment: the pre-flash check and the
                    // post-replug verify both feed it via dump() callbacks
                    if !matches!(self.phase, Phase::Flashed) {
                        // percentage text sits on the ACCENT fill: force light text
                        // and darken the track so white stays readable at low progress
                        ui.scope(|ui| {
                            let v = &mut ui.style_mut().visuals;
                            v.override_text_color = Some(egui::Color32::WHITE);
                            v.extreme_bg_color = DARK_CARD;
                            ui.add(
                                egui::ProgressBar::new(self.progress.clamp(0.0, 1.0))
                                    .fill(ACCENT)
                                    .show_percentage(),
                            );
                        });
                    }
                    if matches!(self.phase, Phase::Replug) {
                        if self.write_pass {
                            ui.label(t!("replug_params"));
                        } else {
                            ui.label(t!("replug_wait"));
                        }
                    } else if matches!(self.phase, Phase::Flashed) {
                        ui.label(t!("flash_replug"));
                    } else if self.write_pass && self.write_verifying {
                        ui.label(t!("verify_params"));
                    } else if self.write_pass {
                        ui.label(t!("write_streaming"));
                    } else if self.verifying {
                        ui.label(t!("verifying"));
                    } else if self.progress > 0.0 {
                        ui.label(t!("flash_started"));
                    }
                }
                _ if self.flash_ok => {
                    ui.scope(|ui| {
                        let v = &mut ui.style_mut().visuals;
                        v.override_text_color = Some(egui::Color32::WHITE);
                        v.extreme_bg_color = DARK_CARD;
                        ui.add(
                            egui::ProgressBar::new(1.0).fill(ACCENT).show_percentage(),
                        );
                    });
                    ui.label(t!("flash_done"));
                }
                _ => {}
            }
            if let Some(note) = &self.lens_note {
                ui.label(egui::RichText::new(note).weak());
            }
            if let Some(err) = &self.last_error {
                ui.add_space(8.0);
                ui.colored_label(
                    status_err(self.dark),
                    format!("{}: {}", t!("error_label"), localize_error(err)),
                );
            }
        });
        if self.confirm_flash {
        // flashing a debug build? warn about the log-trail flash wear
        let flashing_debug = match self.web_image.as_ref() {
            Some((n, _)) => n.contains("-debug."),
            None => self.image_path.as_ref().is_some_and(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains("-debug."))
            }),
        };
        let mut open = true;
        egui::Window::new(t!("flash_btn"))
            .collapsible(false)
            .resizable(false)
            .fixed_size(egui::vec2(260.0, if flashing_debug { 170.0 } else { 100.0 }))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    ui.label(t!("confirm_flash_msg"));
                    if flashing_debug {
                        ui.add_space(4.0);
                        ui.colored_label(status_err(self.dark), t!("debug_warn"));
                    }
                });
                ui.add_space(8.0);
                ui.vertical_centered_justified(|ui| {
                    let ok = egui::Button::new(t!("confirm_ok")).fill(ACCENT);
                    if ui.add(ok).clicked() {
                        self.confirm_flash = false;
                        self.start_flash(ctx);
                    }
                    if ui.button(t!("cancel")).clicked() {
                        self.confirm_flash = false;
                    }
                });
            });
        if !open {
            self.confirm_flash = false;
        }
        }
        if self.scale_help {
            let win = egui::Window::new(t!("col_scale"))
                .collapsible(false)
                .resizable(false)
                .pivot(egui::Align2::CENTER_CENTER)
                .fixed_pos(ctx.screen_rect().center())
                .show(ctx, |ui| {
                    ui.label(t!("scale_help"));
                });
            // click anywhere outside the popup closes it -- but never on
            // the frame it opened (that click is the "?" press itself)
            if let Some(r) = win {
                if !self.scale_help_settled {
                    self.scale_help_settled = true;
                } else {
                    let (pos, clicked) =
                        ctx.input(|i| (i.pointer.interact_pos(), i.pointer.any_click()));
                    if clicked && !pos.map_or(false, |p| r.response.rect.contains(p)) {
                        self.scale_help = false;
                        self.scale_help_settled = false;
                    }
                }
            }
        }
        if self.xpd_help {
            let win = egui::Window::new(t!("col_xpd"))
                .collapsible(false)
                .resizable(false)
                .fixed_size(egui::vec2(320.0, 60.0))
                .pivot(egui::Align2::CENTER_CENTER)
                .fixed_pos(ctx.screen_rect().center())
                .show(ctx, |ui| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        ui.label(t!("xpd_help"));
                    });
                    ui.add_space(8.0);
                    ui.vertical_centered_justified(|ui| {
                        if ui
                            .add(egui::Button::new(t!("xpd_help_ok")).fill(ACCENT))
                            .clicked()
                        {
                            self.xpd_help = false;
                        }
                    });
                });
            // click anywhere outside the popup closes it -- but never on
            // the frame it opened (that click is the "?" press itself)
            if let Some(r) = win {
                if !self.scale_help_settled {
                    self.scale_help_settled = true;
                } else {
                    let (pos, clicked) =
                        ctx.input(|i| (i.pointer.interact_pos(), i.pointer.any_click()));
                    if clicked && !pos.map_or(false, |p| r.response.rect.contains(p)) {
                        self.xpd_help = false;
                        self.scale_help_settled = false;
                    }
                }
            }
        }
    }

    /// wasm-only params library popup: save/load/delete named presets in
    /// localStorage. Device readings still overwrite the table on connect.
    #[cfg(target_arch = "wasm32")]
    fn presets_window(&mut self, ctx: &egui::Context) {
        if !self.show_lib {
            // closed: the pending name has no reason to survive a reopen
            if !self.lib_name.is_empty() {
                self.lib_name.clear();
            }
            return;
        }
        let mut lib = match crate::library::load_library() {
            Ok(l) => l,
            Err(e) => {
                self.lib_note = Some(t!("lib_save_failed").replace("{{err}}", &e));
                return;
            }
        };
        let locked = self.locked();
        let mut do_load: Option<String> = None;
        let mut do_del: Option<String> = None;
        // disarm when the armed preset is gone
        if let Some(a) = &self.lib_del_arm {
            if !lib.contains_key(a) {
                self.lib_del_arm = None;
            }
        }
        let dark = self.dark;
        let note = self.lib_note.clone();
        let win = egui::Window::new(egui::RichText::new(t!("params_lib")).strong())
            .anchor(egui::Align2::CENTER_CENTER, [0.0_f32, 0.0_f32])
            .default_width(360.0_f32)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_min_width(330.0_f32);
                // save row: input grows, accent primary button
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.lib_name)
                            .hint_text(egui::RichText::new(t!("lib_name_ph")).color(egui::Color32::GRAY))
                            .desired_width(220.0_f32),
                    );
                    let name = self.lib_name.trim().to_string();
                    let has_rows = crate::library::rows_to_preset(&self.rows, self.hw_sel)
                        .rows
                        .len()
                        > 0;
                    let tip = if has_rows {
                        String::new()
                    } else {
                        t!("lib_table_empty").to_string()
                    };
                    let name_ok = crate::library::valid_preset_name(&name).is_ok();
                    let save = ui
                        .add_enabled(
                            name_ok && has_rows,
                            egui::Button::new(egui::RichText::new(t!("lib_save")).color(egui::Color32::WHITE))
                                .fill(ACCENT),
                        )
                        .on_hover_text(&tip);
                    if (save.clicked() || resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        && crate::library::valid_preset_name(&name).is_ok() && has_rows
                    {
                        let preset = crate::library::rows_to_preset(&self.rows, self.hw_sel);
                        if preset.rows.is_empty() {
                            // belt and suspenders: the button is disabled, but
                            // Enter keying must not save an empty table either
                            self.lib_note = Some(t!("lib_table_empty").to_string());
                        } else {
                            match crate::library::valid_preset_name(&name) {
                            Err(_) => self.lib_note = Some(t!("lib_name_invalid").to_string()),
                            Ok(name) => {
                                lib.insert(name, preset);
                                match crate::library::save_library(&lib) {
                                    Ok(()) => {
                                        self.lib_note = Some(t!("lib_saved").to_string());
                                        self.lib_name.clear();
                                        self.show_lib = false;
                                    }
                                        Err(e) => {
                                            self.lib_note = Some(t!("lib_save_failed").replace("{{err}}", &e))
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
                // status note
                if let Some(note) = &note {
                    let err = note.contains(&t!("lib_save_failed").to_string()) || note.contains(&t!("lib_name_invalid").to_string());
                    ui.label(
                        egui::RichText::new(note)
                            .small()
                            .color(if err { status_err(dark) } else { status_ok(dark) }),
                    );
                }
                ui.separator();
                if lib.is_empty() {
                    ui.add_space(8.0_f32);
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(t!("lib_empty")).weak().small());
                    });
                    ui.add_space(8.0_f32);
                }
                egui::ScrollArea::vertical().max_height(240.0_f32).show_rows(
                    ui,
                    30.0_f32,
                    lib.len(),
                    |ui, range| {
                        for i in range {
                            let (name, p) = lib.iter().nth(i).unwrap();
                            let armed = self.lib_del_arm.as_deref() == Some(name.as_str());
                            // card-like row: preset name strong, slot count weak, actions right
                            // match the WINDOW's visuals (may differ from the
                            // app-level dark flag), so rows never invert
                            let v = &ui.visuals().clone();
                            egui::Frame::none()
                                .fill(v.faint_bg_color)
                                .stroke(if armed {
                                    egui::Stroke::new(1.0_f32, egui::Color32::RED)
                                } else {
                                    v.widgets.inactive.bg_stroke
                                })
                                .rounding(6.0_f32)
                                .inner_margin(egui::Margin::symmetric(8.0, 5.0))
                                .show(ui, |ui| {
                                    ui.set_min_width(306.0_f32);
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(name).strong());
                                        ui.label(
                                            egui::RichText::new(format!("{} {}", p.rows.len(), t!("lib_slots")))
                                                .weak()
                                                .small(),
                                        );
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(if armed {
                                                        egui::RichText::new(t!("lib_delete_confirm")).color(egui::Color32::RED)
                                                    } else {
                                                        egui::RichText::new(t!("lib_delete")).weak()
                                                    }),
                                                )
                                                .clicked()
                                            {
                                                if armed {
                                                    do_del = Some(name.clone());
                                                } else {
                                                    self.lib_del_arm = Some(name.clone());
                                                }
                                            }
                                            if ui
                                                .add_enabled(
                                                    !locked,
                                                    egui::Button::new(
                                                        egui::RichText::new(t!("lib_load")).color(ACCENT),
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                do_load = Some(name.clone());
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0_f32);
                        }
                    },
                );
            });
        // click outside closes (same pattern as the about window)
        let clicked = ctx.input(|i| i.pointer.any_click());
        let pos = ctx.input(|i| i.pointer.interact_pos());
        let outside = win
            .map(|w| pos.map(|p| w.response.rect.contains(p)) != Some(true))
            .unwrap_or(false);
        let just_opened = std::mem::take(&mut self.lib_just_opened);
        if clicked && outside && !just_opened {
            self.show_lib = false;
            self.lib_del_arm = None;
        }
        if let Some(n) = do_del {
            lib.remove(&n);
            self.lib_del_arm = None;
            if let Err(e) = crate::library::save_library(&lib) {
                self.lib_note = Some(t!("lib_save_failed").replace("{{err}}", &e));
            }
        }
        if let Some(n) = do_load {
            if !self.locked() {
                if let Some(p) = lib.get(&n).cloned() {
                    crate::library::apply_preset(&p, &mut self.rows, &mut self.hw_sel);
                    self.hw_edited = true;
                    // a stale validation error must not block the next flash
                    // after the table has been replaced
                    self.last_error = None;
                    self.lib_note = Some(t!("lib_load_done").replace("{{name}}", &n));
                    self.show_lib = false;
                }
            }
        }
    }

    fn params_section(&mut self, ui: &mut egui::Ui) {
        let lens_list = self.lens_list.clone();
        let dark = self.dark;
        card(ui, dark, |ui| {
            ui.label(egui::RichText::new(t!("params_section").to_uppercase()).small().weak());
            ui.add_space(4.0);
            let locked = self.locked();
            let any_data = self
                .rows
                .iter()
                .any(|r| !(r.name.trim().is_empty() && r.xpd.trim().is_empty() && r.scale.trim().is_empty()));
            if !any_data {
                self.only_with_data = false;
            }
            ui.horizontal(|ui| {
                ui.label(t!("hw_version"));
                for (label, v) in [("v1", 1_u32), ("v2", 2)] {
                    if ui
                        .add_enabled(!locked, egui::RadioButton::new(self.hw_sel == v, label))
                        .clicked()
                    {
                        self.hw_sel = v;
                        self.hw_edited = true;
                        log::info!("hardware version -> v{v}");
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    #[cfg(target_arch = "wasm32")]
                    if ui
                        .add_enabled(!locked, egui::Button::new(t!("params_lib")))
                        .clicked()
                    {
                        self.show_lib = !self.show_lib;
                        // the click that opens must not immediately close
                        self.lib_just_opened = true;
                    }
                    if ui
                        .add_enabled(
                            any_data,
                            egui::Checkbox::new(&mut self.only_with_data, t!("only_with_data")),
                        )
                        .changed()
                    {
                        log::info!("only-with-data -> {}", self.only_with_data);
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                let mut changed = false;
                changed |= ui
                    .add_enabled(
                        !locked,
                        egui::Checkbox::new(&mut self.gesture_inf, t!("gesture_inf")),
                    )
                    .changed();
                changed |= ui
                    .add_enabled(
                        !locked,
                        egui::Checkbox::new(&mut self.gesture_macro, t!("gesture_macro")),
                    )
                    .changed();
                changed |= ui
                    .add_enabled(
                        !locked,
                        egui::Checkbox::new(&mut self.gesture_identity, t!("gesture_identity")),
                    )
                    .changed();
                if changed {
                    self.gestures_edited = true;
                    log::info!(
                        "gestures -> inf={} macro={} identity={}",
                        self.gesture_inf,
                        self.gesture_macro,
                        self.gesture_identity
                    );
                }
            });
            ui.add_space(4.0);
            ui.add_space(4.0);
            // the exit-pupil sweep state, read straight from the CAL2 row:
            // this is what the f/32 gesture is doing right now
            if let Some(s) = &self.device_sweep {
                let line = if s.fresh {
                    let qual = if s.qualified {
                        t!("sweep_qualified")
                    } else {
                        t!("sweep_unqualified")
                    };
                    t!("sweep_status")
                        .replace("{{focal}}", &s.focal.to_string())
                        .replace("{{round}}", &(s.idx + 1).to_string())
                        .replace("{{stage}}", if s.idx < 7 { "1" } else { "2" })
                        .replace("{{idle}}", &s.idle.to_string())
                        .replace("{{best}}", &format!("{}mm", format_xpd_mm(s.best)))
                        .replace("{{score}}", &s.best_score.to_string())
                        .replace("{{qual}}", &qual)
                } else {
                    t!("sweep_stale")
                        .replace("{{focal}}", &s.focal.to_string())
                        .replace("{{round}}", &(s.idx + 1).to_string())
                        .replace("{{best}}", &format!("{}mm", format_xpd_mm(s.best)))
                };
                ui.label(egui::RichText::new(line).small());
            }
            ui.add_space(4.0);
            // FIXED height: every pixel budget guessed from the viewport
            // drifted and pushed the flash/actions cards below the fold.
            // A fixed table keeps the whole layout inside one screen at
            // any window height; taller windows just add whitespace.
            const TABLE_H: f32 = 250.0;
            let table_h = TABLE_H.max(120.0_f32);
            // any edit invalidates the previous validation error; otherwise
            // an error from a value the user already fixed/cleared stays
            // pinned under the form until the next flash click
            let edited = std::cell::Cell::new(false);
            egui_extras::TableBuilder::new(ui)
                .id_salt("presets")
                .vscroll(true)
                .max_scroll_height(table_h)
                .column(egui_extras::Column::auto())
                .column(egui_extras::Column::auto().clip(true))
                // generous but fixed -- a stretching column pushes the exit
                // pupil column to the far edge of the card
                .column(egui_extras::Column::auto().clip(true))
                .column(egui_extras::Column::auto())
                .column(egui_extras::Column::auto())
                .header(22.0_f32, |mut h| {
                    h.col(|ui| { ui.strong(t!("col_stop")); });
                    h.col(|ui| { ui.strong(t!("col_focal")); });
                    h.col(|ui| { ui.strong(t!("col_name")); });
                    h.col(|ui| {
                        ui.horizontal(|ui| {
                            ui.strong(t!("col_xpd"));
                            if ui
                                .add(
                                    egui::Label::new(egui::RichText::new("?").small().color(ACCENT))
                                        .sense(egui::Sense::click()),
                                )
                                .clicked()
                            {
                                self.xpd_help = true;
                            }
                        });
                    });
                })
                .body(|mut body| {
                    let filter = self.only_with_data;
                    for (i, row) in self.rows.iter_mut().enumerate() {
                        if filter
                            && row.name.trim().is_empty()
                            && row.xpd.trim().is_empty()
                            && row.scale.trim().is_empty()
                        {
                            continue;
                        }
                        // the f/1.4 slot is the firmware's identity toggle
                        // since 2.12.0 -- hidden, not removed: the slot's
                        // index carries presets, and the flashed table keeps
                        // the 14 mm entry so no persisted index shifts
                        if lens_table::select_av(FOCALS[i]) == lens_table::ID_SWITCH_AV {
                            continue;
                        }
                        body.row(26.0_f32, |mut r| {
                            r.col(|ui| {
                                // the dial stop is fixed: the user edits the
                                // focal only, never the stop's AV code
                                ui.label(egui::RichText::new(&row.stop).weak());
                            });
                            r.col(|ui| {
                                let resp = ui.add_enabled(
                                    !locked,
                                    egui::TextEdit::singleline(&mut row.user_focal)
                                        .desired_width(70.0),
                                );
                                if resp.changed() {
                                    edited.set(true);
                                }
                            });
                            r.col(|ui| {
                                // editable combo, built by hand: egui's own
                                // ComboBox cannot host a TextEdit (clicking it
                                // closes the popup, issue #2575), so this is a
                                // text field whose arrow toggles a plain popup
                                // anchored below it; the popup closes on clicks
                                // outside (CloseOnClickOutside)
                                ui.add_enabled_ui(!locked, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        let name_resp = ui.add(
                                            egui::TextEdit::singleline(&mut row.name)
                                                .desired_width(180.0_f32)
                                        );
                                        if name_resp.changed() {
                                            edited.set(true);
                                        }
                                        let popup_id = ui.make_persistent_id(format!(
                                            "lens-pick-{}",
                                            row.stop
                                        ));
                                        // half-size glyph, no frame/border
                                        let arrow = ui.add(
                                            egui::Button::new(
                                                egui::RichText::new(t!("combo_arrow"))
                                                    .size(8.0),
                                            )
                                            .frame(false)
                                            .min_size(egui::vec2(20.0, name_resp.rect.height())),
                                        );
                                        if arrow.clicked() {
                                            ui.memory_mut(|m| m.toggle_popup(popup_id));
                                        }
                                        if ui.memory(|m| m.is_popup_open(popup_id)) {
                                            // hand-anchored popup: egui's
                                            // popup_below_widget closes on the
                                            // arrow click when anchored to the
                                            // name field, so manage open/close
                                            // manually (IgnoreClicks semantics)
                                            let area = egui::Area::new(popup_id)
                                                .order(egui::Order::Foreground)
                                                .fixed_pos(
                                                    name_resp.rect.left_bottom()
                                                        + egui::vec2(0.0, 2.0),
                                                );
                                            let area_resp = area.show(ui.ctx(), |ui| {
                                                egui::Frame::popup(ui.style()).show(ui, |ui| {
                                                    ui.set_min_width(180.0);
                                                    egui::ScrollArea::vertical()
                                                        .max_height(200.0)
                                                        .show(ui, |ui| {
                                                            let focal = row
                                                                .user_focal
                                                                .trim()
                                                                .parse::<u16>()
                                                                .ok();
                                                            let q =
                                                                row.name.trim().to_lowercase();
                                                            for e in lens_list.iter() {
                                                                if focal != Some(e.focal_mm) {
                                                                    continue;
                                                                }
                                                                if !q.is_empty()
                                                                    && !e
                                                                        .name
                                                                        .to_lowercase()
                                                                        .contains(&q)
                                                                {
                                                                    continue;
                                                                }
                                                                let label = format!(
                                                                    "{} ({:.1}mm)",
                                                                    e.name,
                                                                    e.xpd as f64 / 10.0
                                                                );
                                                                if ui
                                                                    .selectable_label(
                                                                        false, label,
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    row.name =
                                                                        e.name.to_string();
                                                                    row.xpd =
                                                                        format_xpd_mm(e.xpd);
                                                                    edited.set(true);
                                                                    ui.memory_mut(|m| {
                                                                        m.close_popup()
                                                                    });
                                                                }
                                                            }
                                                        });
                                                })
                                            });
                                            let clicked_outside = ui
                                                .input(|i| i.pointer.any_click())
                                                && !name_resp.hovered()
                                                && !arrow.hovered()
                                                && !area_resp.response.hovered();
                                            if clicked_outside {
                                                ui.memory_mut(|m| m.close_popup());
                                            }
                                        }
                                    });
                                });
                            });
                            r.col(|ui| {
                                let resp = ui.add_enabled(
                                    !locked,
                                    egui::TextEdit::singleline(&mut row.xpd)
                                        .desired_width(70.0),
                                );
                                if resp.changed() {
                                    edited.set(true);
                                }
                            });
                        });
                    }
                });
            if edited.get() {
                self.last_error = None;
            }
        });
    }

    /// The flash button (also drives the post-flash params write).
    fn flash_button(&mut self, ui: &mut egui::Ui) {
        let flash_clicked = ui.add_enabled(
            !self.locked() && self.image_path.is_some() && self.manifest_path.is_some(),
            egui::Button::new(egui::RichText::new(t!("flash_btn")).strong()).fill(ACCENT),
        );
        if flash_clicked.clicked() {
            log::info!("flash clicked: image {:?}, manifest {:?}", self.image_path, self.manifest_path);
            // one button: flash the image, then write the table's
            // names/exit pupils -- save the table FIRST so the
            // flashed sidecar patches match the cfg written, and
            if self.manifest_path.is_none() {
                self.last_error = Some(t!("manifest_required").to_string());
                return;
            }
            // STOCK: the lens table does not exist in a stock image --
            // its validation must not block the flash, nothing from it
            // is written (start_flash skips it too)
            #[cfg(target_arch = "wasm32")]
            let stock = self
                .firmware_entries
                .get(self.firmware_sel)
                .map(|e| e.stock)
                .unwrap_or(false);
            #[cfg(not(target_arch = "wasm32"))]
            let stock = false;
            if stock {
                self.confirm_flash = true;
                return;
            }
            // the table must validate before anything leaves
            self.save_sidecar();
            if self.last_error.is_some() {
                return;
            }
            match self.collect_changes() {
                Err(e) => self.last_error = Some(e),
                Ok(_) => self.confirm_flash = true,
            }
        }
    }

    fn start_flash(&mut self, ctx: &egui::Context) {
        if self.manifest_path.is_none() {
            self.last_error = Some(t!("manifest_required").to_string());
            return;
        }
        // STOCK: the modded lens table does not exist in a stock image --
        // no sidecar is built and no cfg change rides along; the bytes go
        // to the flash untouched (the hint at the selector says so).  The
        // firmware list is a web concept: native always flashes a picked
        // file with the modded layout.
        #[cfg(target_arch = "wasm32")]
        let stock = self
            .firmware_entries
            .get(self.firmware_sel)
            .map(|e| e.stock)
            .unwrap_or(false);
        #[cfg(not(target_arch = "wasm32"))]
        let stock = false;
        if !stock {
            // rebuild the sidecar from the CURRENT rows: the confirm dialog is
            // non-modal, so edits between "flash clicked" and "confirm" must
            // not flash a sidecar captured at click time
            self.save_sidecar();
            if self.last_error.is_some() {
                return;
            }
        }
        let changes = if stock {
            Vec::new()
        } else {
            match self.collect_changes() {
                Err(e) => {
                    self.last_error = Some(e);
                    return;
                }
                Ok(mut changes) => {
                    // the device's name/scale rows still carry focal keys: the
                    // write pass would lay the table's (blank) view over them
                    // before the firmware ever migrates them -- flash only,
                    // and the post-reboot rescan shows the migrated rows
                    if self.cfg_keys_legacy {
                        changes.retain(|c| !matches!(c, CfgChange::SetNames(_) | CfgChange::SetScales(_)));
                        self.last_error = Some(t!("legacy_cfg_refuse").to_string());
                    }
                    changes
                }
            }
        };
        self.phase = Phase::Working;
        self.progress = 0.0;
        self.flash_ok = false;
        self.last_error = None;
        self.write_pass = false;
        self.table_dirty = true;
        log::info!("flash button clicked (web_image {}, stock {})",
            if self.web_image.is_some() { "loaded" } else { "MISSING" },
            stock);
        let path = self.image_path.clone().unwrap();
        let manifest = self.manifest_path.clone();
        let image = self.web_image.clone();
        let sidecar = if stock || image.is_none() { None } else { self.web_sidecar.clone() };
        let manifest_bytes = self.web_manifest.clone();
        let cmd = Command::FlashAndWrite { path, manifest, changes, image, sidecar, manifest_bytes, stock };
        #[cfg(target_arch = "wasm32")]
        send_cmd_with_connect(cmd, &self.cmd_tx, &self.msg_tx);
        #[cfg(not(target_arch = "wasm32"))]
        self.cmd_tx.send(cmd).ok();
        ctx.request_repaint();
    }

    fn load_sidecar(&mut self) {
        let Some(sc_path) = self.sidecar_path.clone() else { return };
        let Some(image_path) = self.image_path.clone() else { return };
        // wasm has no disk: no sidecar file exists, so seed the names from
        // the in-memory image -- otherwise the blank rows would be patched
        // over the image's real names at flash time
        let bytes = if self.web_image.is_some() {
            self.web_image.as_ref().unwrap().1.clone()
        } else {
            let Ok(bytes) = std::fs::read(&image_path) else { return };
            bytes
        };
        if self.web_image.is_none() {
            if let Ok(Some(sc)) = Sidecar::load(&sc_path) {
                for (i, row) in self.rows.iter_mut().enumerate() {
                    if let Some(e) = sc.entries.get(i) {
                        // never clobber a cell the user has edited: a name cell
                        // counts as edited when non-empty, focal/stop when it
                        // differs from the firmware default
                        if row.name.trim().is_empty() {
                            row.name = e.name.clone();
                        }
                        let focal_default = FOCALS[i].to_string();
                        if row.user_focal.trim() == focal_default {
                            row.user_focal = e
                                .user_focal_mm
                                .map(|f| f.to_string())
                                .unwrap_or(focal_default);
                        }
                        let stop_default = stop_label(lens_table::select_av(FOCALS[i]));
                        if row.stop.trim() == stop_default {
                            row.stop = e
                                .user_select_av
                                .map(|av| stop_label(av))
                                .unwrap_or(stop_default);
                        }
                    }
                }
                return;
            }
        }
        // no sidecar: fall back to the image's own names
        if let Ok(off) = lens_table::locate(&bytes) {
            if let Ok(names) = lens_table::names(&bytes, off) {
                for (i, row) in self.rows.iter_mut().enumerate() {
                    if row.name.trim().is_empty() {
                        row.name = names.get(i).cloned().unwrap_or_default();
                    }
                }
            }
        }
    }

    fn save_sidecar(&mut self) {
        let (Some(sc_path), Some(image_path)) =
            (self.sidecar_path.clone(), self.image_path.clone())
        else {
            self.last_error = Some(t!("no_device_hint").to_string());
            return;
        };
        let bytes = match &self.web_image {
            Some((_, b)) => b.clone(),
            None => {
                let Ok(bytes) = std::fs::read(&image_path) else { return };
                bytes
            }
        };
        let mut entries = Vec::with_capacity(self.rows.len());
        let mut seen_avs: std::collections::HashSet<u16> = std::collections::HashSet::new();
        for (i, r) in self.rows.iter().enumerate() {
            let user_focal_mm = match r.user_focal.trim().parse::<u16>() {
                Ok(f) if (10..=1000).contains(&f) => (f != FOCALS[i]).then_some(f),
                Ok(f) => {
                    self.last_error =
                        Some(format!("{} ({}: {})", t!("focal_invalid"), STOPS[i], f));
                    return;
                }
                Err(_) => {
                    self.last_error =
                        Some(format!("{} ({})", t!("focal_invalid"), STOPS[i]));
                    return;
                }
            };
            let user_select_av = match Self::parse_stop_av(r, i) {
                Ok(v) => v.filter(|&av| av != lens_table::select_av(FOCALS[i])),
                Err(e) => {
                    self.last_error = Some(e);
                    return;
                }
            };
            let eff_av = user_select_av.unwrap_or_else(|| lens_table::select_av(FOCALS[i]));
            if seen_avs.contains(&eff_av) {
                self.last_error =
                    Some(t!("av_duplicate").replace("{{stop}}", if r.stop.trim().is_empty() { STOPS[i] } else { r.stop.trim() }));
                return;
            }
            seen_avs.insert(eff_av);
            entries.push(SidecarEntry {
                select_av: lens_table::select_av(FOCALS[i]),
                focal_mm: FOCALS[i],
                name: r.name.clone(),
                user_focal_mm,
                user_select_av,
            });
        }
        let sc = Sidecar {
            image_sha256: sha256(&bytes),
            schema: sidecar::SCHEMA,
            entries,
        };
        if let Err(e) = sc.validate() {
            self.last_error = Some(e.to_string());
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            // no disk: keep the sidecar in memory so the flash pass can
            // patch the in-memory image with it
            self.web_sidecar = Some(sc);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.last_error = sc.save(&sc_path).err().map(|e| e.to_string());
            if self.last_error.is_none() {
                log::info!("sidecar saved: {}", sc_path.display());
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = sc_path;
    }

    /// A row's effective cfg key: the dial code the flashed table entry
    /// will carry (the firmware looks cfg records up by select_av, so a
    /// patched stop moves the key with it).  None = the stock stop.
    fn parse_stop_av(r: &RowEdit, i: usize) -> std::result::Result<Option<u16>, String> {
        if r.stop.trim().is_empty() {
            return Ok(None);
        }
        match r.stop.trim().parse::<f64>() {
            Ok(f) if f > 0.0 => {
                // >= 10 is typed in whole stops: drop the fraction
                let f = if f >= 10.0 { f.floor() } else { f };
                Ok(Some(lens_table::av_from_f_number(f)))
            }
            _ => Err(format!("{} ({})", t!("stop_invalid"), STOPS[i])),
        }
    }

    /// Validate the table and turn it into cfg changes -- empty when the
    /// table matches the device (the flash pass then runs alone).  Errors
    /// name the offending row BEFORE any byte leaves.
    fn collect_changes(&self) -> std::result::Result<Vec<CfgChange>, String> {
        let mut changes = Vec::new();
        // The cfg keys are each slot's effective dial code; two slots on
        // one code would share (and lose) records, so duplicates refuse
        // here just like in the sidecar.
        let mut eff_avs = Vec::with_capacity(self.rows.len());
        let mut seen_avs = std::collections::HashSet::new();
        for (i, r) in self.rows.iter().enumerate() {
            match r.user_focal.trim().parse::<u16>() {
                Ok(f) if (10..=1000).contains(&f) => {}
                _ => {
                    return Err(format!("{} ({})", t!("focal_invalid"), STOPS[i]));
                }
            }
            let eff_av = Self::parse_stop_av(r, i)?
                .unwrap_or_else(|| lens_table::select_av(FOCALS[i]));
            if !seen_avs.insert(eff_av) {
                let stop = if r.stop.trim().is_empty() {
                    STOPS[i].to_string()
                } else {
                    r.stop.trim().to_string()
                };
                return Err(t!("av_duplicate").replace("{{stop}}", &stop));
            }
            eff_avs.push(eff_av);
        }
        let names: Vec<(u16, String)> = self
            .rows
            .iter()
            .enumerate()
            .filter(|&(_, r)| !r.name.trim().is_empty())
            .map(|(i, r)| (eff_avs[i], r.name.trim().to_string()))
            .collect();
        // always write what the screen shows: the table is authoritative,
        // never merge silently with what the device happens to hold
        changes.push(CfgChange::SetNames(names));
        // the scale row only goes down when it differs from the device's --
        // blank cells mean "use the firmware's compiled-in table" (scale 0)
        let scales: Vec<(u16, u16)> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let s = r.scale.trim();
                if s.is_empty() {
                    return Ok((eff_avs[i], 0));
                }
                s.parse::<u16>()
                    .map(|v| (eff_avs[i], v))
                    .map_err(|_| format!("{} ({})", t!("scale_invalid"), STOPS[i]))
            })
            .collect::<std::result::Result<_, _>>()?;
        changes.push(CfgChange::SetScales(scales));
        // the hardware version row: written only when the radio differs from
        // the device (an unset row means the firmware default, 2)
        if self.hw_sel != self.device_hw.unwrap_or(2) {
            changes.push(CfgChange::SetHw(self.hw_sel));
        }
        // the gesture switches: written only when they differ from the
        // device's HW row (absent = all enabled)
        let dev_hw = self.device_hw.unwrap_or(0);
        if self.gesture_inf != (dev_hw & ea9up_core::cfg::HW_GESTURE_INF_OFF == 0)
            || self.gesture_macro != (dev_hw & ea9up_core::cfg::HW_GESTURE_MACRO_OFF == 0)
            || self.gesture_identity
                != (dev_hw & ea9up_core::cfg::HW_GESTURE_IDENTITY_OFF == 0)
        {
            changes.push(CfgChange::SetGestures {
                inf: self.gesture_inf,
                macro_focus: self.gesture_macro,
                identity: self.gesture_identity,
            });
        }
        // per-row journal key: the slot's dial select_av (same derivation
        // as the rescan that seeds the xpd column)
        let avs: Vec<u16> = (0..self.rows.len())
            .map(|i| {
                self.slot_table
                    .as_ref()
                    .and_then(|sf| sf.get(i))
                    .map(|&(av, _)| av)
                    .unwrap_or_else(|| lens_table::select_av(FOCALS[i]))
            })
            .collect();
        for (i, row) in self.rows.iter().enumerate() {
            let av = avs[i];
            let xpd = row.xpd.trim();
            if !xpd.is_empty() {
                match parse_xpd_mm(xpd) {
                    Some(v) => changes.push(CfgChange::SetExitPupil { av, value: v }),
                    None => return Err(format!("{} ({})", t!("xpd_invalid"), STOPS[i])),
                }
            } else if self
                .device_journal
                .as_ref()
                .and_then(|j| ea9up_core::cfg::journal_get(j, av))
                .is_some()
            {
                // a cell emptied from a value the device carries: an empty
                // cell alone means "don't touch", this means "delete"
                changes.push(CfgChange::RemoveExitPupil { av });
            }
        }
        Ok(changes)
    }

}


#[cfg(test)]
mod xpd_mm_tests {
    use super::{format_xpd_mm, parse_xpd_mm};

    #[test]
    fn xpd_round_trips_between_mm_and_firmware_tenths() {
        assert_eq!(format_xpd_mm(650), "65.0");
        assert_eq!(format_xpd_mm(4095), "409.5");
        assert_eq!(format_xpd_mm(200), "20.0");
        assert_eq!(parse_xpd_mm("65"), Some(650));
        assert_eq!(parse_xpd_mm("65.0"), Some(650));
        assert_eq!(parse_xpd_mm("65.50"), Some(655));
        assert_eq!(parse_xpd_mm("20.0"), Some(200));
        assert_eq!(parse_xpd_mm("409.5"), Some(4095));
        assert_eq!(parse_xpd_mm("19.9"), Some(199));
        assert_eq!(parse_xpd_mm("0.5"), Some(5));
        assert_eq!(parse_xpd_mm("65.56"), Some(656));
        assert_eq!(parse_xpd_mm("500"), Some(5000));
        assert_eq!(parse_xpd_mm("0"), None);
        assert_eq!(parse_xpd_mm("-5"), None);
        assert_eq!(parse_xpd_mm("abc"), None);
    }
}

#[cfg(test)]
mod i18n_tests {
    /// Every i18n key the code uses must exist in BOTH locale files --
    /// this is Review Focus #5's guard against boxes / fallback English.
    #[test]
    fn every_used_i18n_key_exists_in_every_locale() {
        let src = format!("{}{}", include_str!("ui.rs"), include_str!("main.rs"));
        let bytes = src.as_bytes();
        let mut used: Vec<&str> = Vec::new();
        let mut from = 0usize;
        while let Some(pos) = src[from..].find("t!(\"") {
            let at = from + pos;
            let prev = if at == 0 { b' ' } else { bytes[at - 1] };
            // `format!("` also ends in t!(" -- require a non-word char before
            if !prev.is_ascii_alphanumeric() {
                let rest = &src[at + 4..];
                if let Some(end) = rest.find('"') {
                    let k = &rest[..end];
                    // keep plain identifier keys only: comments and macros in
                    // this very file must not pollute the scan
                    if !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()) {
                        used.push(k);
                    }
                }
            }
            from = at + 4;
        }
        assert!(!used.is_empty(), "no t!() keys found -- is the scanner broken?");
        for file in ["../locales/zh.yml", "../locales/en.yml"] {
            let yml = include_str!("../locales/zh.yml");
            let yml = if file.ends_with("en.yml") { include_str!("../locales/en.yml") } else { yml };
            for key in &used {
                assert!(
                    yml.contains(&format!("\n{key}:")),
                    "{file} is missing the key {key}"
                );
            }
        }
    }
}

#[cfg(test)]
mod theme_tests {
    use super::*;
    /// Status colors must stay readable on their own background in BOTH
    /// modes -- DARK_GREEN on the dark palette was the old bug.
    #[test]
    fn theme_status_colors_differ_from_background_in_both_modes() {
        for dark in [true, false] {
            let bg = if dark { DARK_BG } else { LIGHT_BG };
            assert_ne!(status_ok(dark), status_err(dark));
            assert_ne!(status_ok(dark), bg);
            assert_ne!(status_err(dark), bg);
        }
        assert_eq!(ACCENT, egui::Color32::from_rgb(31, 111, 235));
    }
}

fn localize_error(raw: &str) -> String {
    // Error detail strings stay English (engineering detail); the classes a
    // user must act on get a localized lead-in so the recovery is readable.
    if raw.contains("may not open it") {
        return match std::env::consts::OS {
            "macos" => t!("err_permission_macos").to_string(),
            "windows" => t!("err_permission_windows").to_string(),
            _ => t!("err_permission").to_string(),
        };
    }
    if raw.contains("no adapter") {
        return format!("{} -- {}", t!("no_device"), t!("no_device_hint"));
    }
    if raw.contains("multiple adapters") {
        return t!("multi_device_hint").to_string();
    }
    if raw.contains("calibration sweep is active") {
        return t!("err_active_cal").to_string();
    }
    if raw.contains("does not survive") || raw.contains("Verify") || raw.contains("flash write failed") {
        return t!("recovery_hint").replace("{{path}}", "/tmp/ea9up-recovery/recovery.bin");
    }
    if raw.contains("does not match this image") {
        return t!("err_sidecar_drift").to_string();
    }
    raw.to_string()
}

#[cfg(test)]
mod stop_label_tests {
    use super::{stop_label, STOPS};

    /// Nominal labels round-trip through the AV grid: the raw grid value
    /// 2^(n/6) would render f/3.5 as "3.6" and f/29 as "28" (2026-12-12).
    #[test]
    fn every_stop_label_round_trips_through_av() {
        for s in STOPS {
            let f = s.trim_start_matches("f/").parse::<f64>().unwrap();
            let av = ea9up_core::lens_table::av_from_f_number(f);
            assert_eq!(stop_label(av), s.trim_start_matches("f/"), "label for {s}");
        }
    }
}

#[cfg(test)]
mod font_tests {
    /// The bundled font is a SUBSET covering exactly font-chars.txt.  Every
    /// character the UI can display (zh.yml is the source of all dynamic
    /// Chinese) must be in that set, or it renders as a box.  Re-run
    /// pyftsubset after editing a locale (see README).
    #[test]
    fn every_displayable_char_is_in_the_font_subset() {
        let chars = include_str!("../assets/font-chars.txt");
        for text in [
            include_str!("../locales/zh.yml"),
            include_str!("../locales/en.yml"),
        ] {
            for c in text.chars() {
                if c.is_whitespace() {
                    continue;
                }
                assert!(chars.contains(c), "char {c:?} is missing from the font subset -- regenerate gui/assets (see README)");
            }
        }
    }
}

#[cfg(test)]
mod patch_tests {
    use super::parse_firmware_index;
    use super::patched_image;
    use super::{firmware_list_for, FirmwareEntry};
    use ea9up_core::lens_table::{self, FOCALS};
    use ea9up_core::sidecar::{Sidecar, SidecarEntry};

    #[test]
    fn parse_firmware_index_reads_the_stock_flag() {
        let text = r#"{"firmwares":[
            {"name":"EA9 1.8.0 (Techart 官方)","image":"ea9-1.8.0-stock.bin","manifest":"ea9-1.8.0-stock-manifest.json","stock":true},
            {"name":"EA9 2.12.2","image":"ea9-2.12.2-debug.bin","manifest":"ea9-2.12.2-debug-manifest.json","debug_image":"ea9-2.12.2-debug.bin","debug_only":true},
            {"name":"EA9 2.10.4","image":"ea9-2.10.4-release.bin","manifest":"ea9-2.10.4-manifest.json"}]}"#;
        let v = parse_firmware_index(text).unwrap();
        assert!(v[0].stock);
        assert!(v[1].debug_only);
        assert!(!v[2].stock);
        assert_eq!(v[0].image, "ea9-1.8.0-stock.bin");
        assert_eq!(v[2].manifest, "ea9-2.10.4-manifest.json");
        let plain = parse_firmware_index(r#"["ea9-2.10.4-release.bin"]"#).unwrap();
        assert!(plain.len() == 1 && !plain[0].stock);
    }

    fn entry_with_debug(debug: Option<&str>) -> FirmwareEntry {
        entry_full(debug.map(|s| s.to_string()), false)
    }

    fn entry_debug_only() -> FirmwareEntry {
        entry_full(Some("x-debug.bin".into()), true)
    }

    fn entry_full(debug_image: Option<String>, debug_only: bool) -> FirmwareEntry {
        FirmwareEntry {
            label: "x".into(),
            image: if debug_only {
                debug_image.clone().unwrap_or_default()
            } else {
                "x-release.bin".into()
            },
            manifest: "x-manifest.json".into(),
            debug_image,
            debug_only,
            stock: false,
        }
    }

    #[test]
    fn debug_mode_filters_the_firmware_list() {
        let entries = vec![
            entry_debug_only(),                   // debug-only: release 未发布
            entry_with_debug(None),
            entry_with_debug(None),
            entry_with_debug(Some("b-debug.bin")),
        ];
        // unchecked: debug-only versions stay hidden
        let (listed, sel) = firmware_list_for(&entries, 2, false);
        assert_eq!(listed, [1, 2, 3]);
        assert_eq!(sel, 2);
        // checked: only debug-capable firmwares list; a selection without
        // a debug image falls to the first of them
        let (listed, sel) = firmware_list_for(&entries, 2, true);
        assert_eq!(listed, [0, 3]);
        assert_eq!(sel, 0);
        // unchecked while a hidden entry carries the selection: the index
        // falls to the first listed one
        let (listed, sel) = firmware_list_for(&entries, 0, false);
        assert_eq!(listed, [1, 2, 3]);
        assert_eq!(sel, 1);
        // checked with a debug-capable selection: it stays
        let (listed, sel) = firmware_list_for(&entries, 3, true);
        assert_eq!(listed, [0, 3]);
        assert_eq!(sel, 3);
        // checked with nothing debug-capable anywhere: the list stays full
        let none: Vec<FirmwareEntry> = (0..2).map(|_| entry_with_debug(None)).collect();
        let (listed, sel) = firmware_list_for(&none, 1, true);
        assert_eq!(listed, [0, 1]);
        assert_eq!(sel, 1);
    }
    use std::path::PathBuf;

    /// A synthetic app image: valid SP word + the 27-entry table embedded.
    fn table_image(dir: &std::path::Path) -> PathBuf {
        let mut app = vec![0xFFu8; 16384];
        app[0..4].copy_from_slice(&0x2000_0800u32.to_le_bytes());
        let mut off = 0x100usize;
        for f in FOCALS {
            app[off..off + 2].copy_from_slice(&lens_table::select_av(f).to_le_bytes());
            app[off + 2..off + 4].copy_from_slice(&f.to_le_bytes());
            off += lens_table::ENTRY_LEN;
        }
        let p = dir.join("img.bin");
        std::fs::write(&p, &app).unwrap();
        p
    }

    fn sidecar_json(path: &std::path::Path, av3: Option<u16>, av4: Option<u16>) {
        let entries: Vec<SidecarEntry> = FOCALS
            .iter()
            .enumerate()
            .map(|(i, &f)| SidecarEntry {
                select_av: lens_table::select_av(f),
                focal_mm: f,
                name: format!("preset {i}"),
                user_focal_mm: (i == 3).then_some(55),
                user_select_av: match i {
                    3 => av3,
                    4 => av4,
                    _ => None,
                },
            })
            .collect();
        let sc = Sidecar {
            // hash must match: reuse sidecar::image_hash
            image_sha256: ea9up_core::sidecar::image_hash(&std::fs::read(
                path.join("img.bin"),
            )
            .unwrap()),
            schema: ea9up_core::sidecar::SCHEMA,
            entries,
        };
        sc.save(&path.join("ea9up.json")).unwrap();
    }

    #[test]
    fn patched_image_applies_focal_and_stop_and_keeps_length() {
        let dir = std::env::temp_dir().join(format!("ea9up-patch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = table_image(&dir);
        sidecar_json(&dir, Some(6656), None);
        let patched = patched_image(&img).unwrap();
        assert_eq!(patched.len(), 16384);
        // locate() must NOT find the table anymore (entry 3 was patched):
        // the flash path locates on the raw image, before patched_image
        assert!(lens_table::locate(&patched).is_err());
        let off = 0x100 + 3 * lens_table::ENTRY_LEN;
        assert_eq!(u16::from_le_bytes(patched[off + 2..off + 4].try_into().unwrap()), 55);
        assert_eq!(u16::from_le_bytes(patched[off..off + 2].try_into().unwrap()), 6656);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patched_image_refuses_duplicate_stops_and_leaves_the_file_alone() {
        let dir = std::env::temp_dir().join(format!("ea9up-patch-dup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = table_image(&dir);
        sidecar_json(&dir, Some(6656), Some(6656));
        let raw = std::fs::read(&img).unwrap();
        assert!(patched_image(&img).is_err());
        assert_eq!(std::fs::read(&img).unwrap(), raw);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod debug_filter_frame_tests {
    use super::{firmware_list_for, parse_firmware_index, FirmwareEntry};
    use eframe::egui;
    use egui::Context;

    #[derive(Clone, Copy)]
    enum ClickTarget {
        Checkbox,
        Combo,
    }

    /// A faithful replica of flash_section's DEBUG-toggle state machine,
    /// driven headlessly: the widget block copied verbatim, with only the
    /// checkbox rect captured so synthetic clicks can hit it.
    struct St {
        entries: Vec<FirmwareEntry>,
        firmware_sel: usize,
        debug_sel: bool,
        loading: bool,
        locked: bool,
        listed_len: usize,
        cb_rect: Option<egui::Rect>,
        combo_rect: Option<egui::Rect>,
        cb_enabled: bool,
    }

    impl St {
        fn new(entries: Vec<FirmwareEntry>) -> Self {
            Self {
                entries,
                firmware_sel: 0,
                debug_sel: false,
                loading: false,
                locked: false,
                listed_len: 0,
                cb_rect: None,
                combo_rect: None,
                cb_enabled: false,
            }
        }

        fn frame(&mut self, ctx: &Context, click: Option<ClickTarget>) {
            let mut input = egui::RawInput::default();
            input.time = Some(0.0);
            let rect = match click {
                Some(ClickTarget::Checkbox) => self.cb_rect,
                Some(ClickTarget::Combo) => self.combo_rect,
                None => None,
            };
            if let Some(rect) = rect {
                let pos = rect.center();
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                });
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                });
            }
            let full_output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut sel = self.firmware_sel;
                    let mut dbg_new;
                    {
                        let entries = &self.entries;
                        let any_debug =
                            entries.iter().any(|e| e.debug_image.is_some());
                        let (listed, sel_new) =
                            firmware_list_for(entries, sel, self.debug_sel);
                        sel = sel_new;
                        let current = entries
                            .get(sel)
                            .map(|e| e.label.clone())
                            .unwrap_or_default();
                        let enabled = !self.locked
                            && !self.loading
                            && !entries.is_empty();
                        dbg_new = self.debug_sel;
                        ui.horizontal(|ui| {
                            ui.label("fw");
                            ui.add_enabled_ui(enabled, |ui| {
                                let inner = egui::ComboBox::from_id_source("firmware_select")
                                    .selected_text(current)
                                    .show_ui(ui, |ui| {
                                        for &i in &listed {
                                            ui.selectable_value(
                                                &mut sel,
                                                i,
                                                &entries[i].label,
                                            );
                                        }
                                    });
                                self.combo_rect = Some(inner.response.rect);
                            });
                            // NOT gated on loading: a toggle during the
                            // fetch must still register -- a disabled box
                            // swallows the uncheck and the filtered list
                            // looks stuck until the next click (2026-12-27
                            // field report).  The toggle only restarts
                            // select_firmware's own fetch.
                            let resp = ui.add_enabled(
                                !self.locked && any_debug,
                                egui::Checkbox::new(&mut dbg_new, "dbg"),
                            );
                            self.cb_rect = Some(resp.rect);
                            self.cb_enabled = resp.enabled;
                            self.listed_len = listed.len();
                        });
                    }
                    let mut sel_changed = sel != self.firmware_sel;
                    if sel_changed {
                        self.debug_sel = self
                            .entries
                            .get(sel)
                            .is_some_and(|e| e.debug_image.is_some())
                            && dbg_new;
                    } else if dbg_new != self.debug_sel {
                        self.debug_sel = dbg_new;
                        sel_changed = true;
                    }
                    if sel_changed {
                        // select_firmware's fetch bookkeeping: on wasm it
                        // sets loading until the fetch completes
                        self.firmware_sel = sel;
                        self.loading = true;
                    }
                });
            });
        }

        /// the fetch completed
        fn complete_load(&mut self) {
            self.loading = false;
        }
    }

    fn entries() -> Vec<FirmwareEntry> {
        vec![
            FirmwareEntry { label: "2.12.2".into(), image: "d2.bin".into(), manifest: "d2.json".into(), debug_image: Some("d2.bin".into()), debug_only: false, stock: false },
            FirmwareEntry { label: "2.12.1".into(), image: "r1.bin".into(), manifest: "r1.json".into(), debug_image: None, debug_only: false, stock: false },
            FirmwareEntry { label: "2.10.4".into(), image: "r4.bin".into(), manifest: "r4.json".into(), debug_image: Some("d4.bin".into()), debug_only: false, stock: false },
        ]
    }

    #[test]
    fn unchecking_restores_the_full_list() {
        let mut ctx = Context::default();
        let mut st = St::new(entries());

        st.frame(&ctx, None); // layout, checkbox unchecked
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // check DEBUG -> arms the filter...
        assert_eq!(st.debug_sel, true, "check must arm the filter");
        st.complete_load();    // the fetch completes
        st.frame(&ctx, None); // ...the narrowed list renders the NEXT frame
        assert_eq!(st.listed_len, 2, "checked: only debug-capable list");
        st.frame(&ctx, None); // settle
        assert_eq!(st.listed_len, 2);
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // uncheck DEBUG -> disarms the filter...
        assert_eq!(st.debug_sel, false, "uncheck must disarm the filter");
        st.frame(&ctx, None); // ...the full list renders the NEXT frame
        assert_eq!(st.listed_len, 3, "unchecked: the full list must restore");
        st.frame(&ctx, None); // settle
        assert_eq!(st.listed_len, 3);
    }

    /// THE OTHER FIELD REPORT: the dropdown is OPEN (popup showing the
    /// filtered list) when the user unchecks the toggle.  egui combo
    /// popups close on a click "elsewhere" -- the question is whether that
    /// also swallows the click, leaving the filter armed.
    #[test]
    fn unchecking_while_the_dropdown_is_open_registers() {
        let mut ctx = Context::default();
        let mut st = St::new(entries());

        st.frame(&ctx, None); // layout
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // check DEBUG
        assert_eq!(st.debug_sel, true);
        st.complete_load();
        st.frame(&ctx, None); // filtered list
        assert_eq!(st.listed_len, 2);

        st.frame(&ctx, Some(ClickTarget::Combo)); // open the dropdown
        assert_eq!(st.debug_sel, true);
        st.frame(&ctx, None); // popup open
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // uncheck, popup open
        assert_eq!(
            st.debug_sel, false,
            "the uncheck click was eaten by the open dropdown",
        );
        st.frame(&ctx, None);
        assert_eq!(st.listed_len, 3, "the full list must restore");
    }

    /// THE FIELD REPORT: the uncheck click lands while the debug image is
    /// still downloading.  The checkbox must not be disabled by the load,
    /// or the click is swallowed and the filtered list looks stuck.
    #[test]
    fn unchecking_during_a_load_registers() {
        let mut ctx = Context::default();
        let mut st = St::new(entries());

        st.frame(&ctx, None); // layout
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // check DEBUG -> filtered, load in flight
        assert_eq!(st.debug_sel, true);
        st.frame(&ctx, None); // settle; the load is STILL in flight
        assert_eq!(st.loading, true, "scenario requires a load in flight");
        st.frame(&ctx, Some(ClickTarget::Checkbox)); // uncheck DURING the load
        assert_eq!(
            st.debug_sel, false,
            "the uncheck click was swallowed by the loading gate",
        );
        st.frame(&ctx, None); // the full list renders the NEXT frame
        assert_eq!(st.listed_len, 3);
        st.complete_load();
    }

    #[test]
    fn live_index_hides_debug_only_when_unchecked() {
        let text = std::fs::read_to_string("/tmp/live-index.json").unwrap();
        let entries = parse_firmware_index(&text).unwrap();
        for e in &entries {
            println!("label={} debug_only={} debug_image={:?}", e.label, e.debug_only, e.debug_image.as_deref());
        }
        let (listed, sel) = firmware_list_for(&entries, 0, false);
        let names: Vec<&str> = listed.iter().map(|&i| entries[i].label.as_str()).collect();
        println!("unchecked listed: {:?}", names);
        assert!(!names.contains(&"EA9 2.12.2"), "2.12.2 must be hidden when unchecked");
        assert_eq!(names.len(), 9, "all release versions restore");
        assert_eq!(sel, 1, "the hidden selection falls to the first listed");
        let (listed, sel) = firmware_list_for(&entries, 0, true);
        let names: Vec<&str> = listed.iter().map(|&i| entries[i].label.as_str()).collect();
        println!("checked listed: {:?}", names);
        assert_eq!(names, ["EA9 2.12.2", "EA9 2.10.4"], "checked: the debug-capable set");
        assert_eq!(sel, 0);
    }

}
