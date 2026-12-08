//! The App: three sections mirroring the approved mockup, all device work
//! on a worker thread (mpsc -> egui repaint), everything locked from the
//! moment a write starts until verification finishes.

use eframe::egui;
use ea9up_core::bootproto::BootProto;
use ea9up_core::cfg::CfgValue;
use ea9up_core::consts::{VID, PID};
use ea9up_core::error::{Error, Result};
use ea9up_core::lens_table::{self, FOCALS};
use ea9up_core::pipeline::{self, CfgChange};
use ea9up_core::sidecar::{self, Sidecar, SidecarEntry};
use ea9up_core::transport_hid;
use rust_i18n::t;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

const STOPS: [&str; 27] = [
    "f/1.4", "f/1.6", "f/1.8", "f/2.0", "f/2.2", "f/2.5", "f/2.8", "f/3.2",
    "f/3.6", "f/4.0", "f/4.5", "f/5.0", "f/5.6", "f/6.3", "f/7.1", "f/8",
    "f/9", "f/10", "f/11", "f/13", "f/14", "f/16", "f/18", "f/20", "f/22",
    "f/25", "f/28",
];

pub enum Command {
    Rescan,
    Flash { path: PathBuf, manifest: Option<PathBuf> },
    WriteParams { path: PathBuf, changes: Vec<CfgChange> },
}

pub enum Msg {
    Params { version: (u8, u8, u8), lens: Option<u8>, hw: Option<u32>, journal: Option<Vec<(u16, u16)>> },
    NoDevice,
    MultipleDevices,
    Progress(f32),
    ReplugWait,
    VerifiedOk,
    Failed(String),
    Busy,
}

pub struct RowEdit {
    user_focal: String,
    name: String,
    xpd: String,
}

enum Phase {
    Idle,
    Working,
    Replug,
}

pub struct App {
    rx: mpsc::Receiver<Msg>,
    cmd_tx: Sender<Command>,
    phase: Phase,
    version: Option<(u8, u8, u8)>,
    progress: f32,
    last_error: Option<String>,
    rows: Vec<RowEdit>,
    sidecar_path: Option<PathBuf>,
    image_path: Option<PathBuf>,
    hw: u32,
    selected_preset: Option<usize>,
    manifest_path: Option<PathBuf>,
    device_lens: Option<u8>,
    device_hw: Option<u32>,
    device_journal: Option<Vec<(u16, u16)>>,
    lang_zh: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let worker_tx = tx.clone();
        std::thread::spawn(move || worker(cmd_rx, worker_tx));
        let rows = FOCALS
            .iter()
            .map(|f| RowEdit { user_focal: f.to_string(), name: String::new(), xpd: String::new() })
            .collect();
        let _ = cc;
        App {
            rx,
            cmd_tx,
            phase: Phase::Idle,
            version: None,
            progress: 0.0,
            last_error: None,
            rows,
            sidecar_path: None,
            image_path: None,
            hw: 2,
            selected_preset: None,
            manifest_path: None,
            device_lens: None,
            device_hw: None,
            device_journal: None,
            lang_zh: rust_i18n::locale().starts_with("zh"),
        }
    }

    fn locked(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn try_msg(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Params { version, lens, hw, journal } => {
                    self.version = Some(version);
                    self.device_lens = lens;
                    self.device_hw = hw;
                    self.device_journal = journal;
                    if let Some(i) = lens {
                        self.selected_preset.get_or_insert(i as usize);
                    }
                    if let Some(h) = hw {
                        self.hw = h;
                    }
                    self.phase = Phase::Idle;
                }
                Msg::NoDevice => {
                    self.version = None;
                    self.phase = Phase::Idle;
                }
                Msg::MultipleDevices => {
                    self.version = None;
                    self.phase = Phase::Idle;
                    self.last_error = Some(t!("multi_device_hint").to_string());
                }
                Msg::Progress(p) => {
                    self.progress = p;
                    self.phase = Phase::Working;
                }
                Msg::ReplugWait => self.phase = Phase::Replug,
                Msg::VerifiedOk => {
                    self.phase = Phase::Idle;
                    self.last_error = None;
                }
                Msg::Failed(e) => {
                    self.phase = Phase::Idle;
                    self.last_error = Some(e);
                }
                Msg::Busy => {}
            }
        }
    }
}

fn worker(cmd_rx: mpsc::Receiver<Command>, tx: Sender<Msg>) {
    let open = || -> Result<BootProto<transport_hid::HidTransport>> {
        Ok(BootProto::new(transport_hid::open(VID, PID)?))
    };
    let report = |tx: &Sender<Msg>, e: &Error| {
        let _ = tx.send(Msg::Failed(e.to_string()));
    };
    for cmd in cmd_rx {
        match cmd {
            Command::Rescan => match open() {
                Err(Error::NoDevice) => {
                    let _ = tx.send(Msg::NoDevice);
                }
                Err(Error::MultipleDevices(_)) => {
                    let _ = tx.send(Msg::MultipleDevices);
                }
                Err(e) => report(&tx, &e),
                Ok(mut p) => match pipeline::read_device(&mut p) {
                    Ok(st) => {
                        let _ = tx.send(Msg::Params {
                            version: st.version,
                            lens: ea9up_core::cfg::decode_region(&st.cfg)
                                .into_iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_LENS)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::U32(i) => Some(i as u8),
                                    _ => None,
                                }),
                            hw: ea9up_core::cfg::decode_region(&st.cfg)
                                .into_iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_HW)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::U32(i) => Some(i),
                                    _ => None,
                                }),
                            journal: ea9up_core::cfg::decode_region(&st.cfg)
                                .into_iter()
                                .find(|(t, _, _)| *t == ea9up_core::cfg::T_CALRES)
                                .and_then(|(_, v, _)| match v {
                                    CfgValue::Journal(j) => Some(j),
                                    _ => None,
                                }),
                        });
                    }
                    Err(e) => report(&tx, &e),
                },
            },
            Command::Flash { path, manifest } => {
                let _ = tx.send(Msg::Busy);
                if let Err(e) = do_flash(&path, manifest.as_deref(), &tx, &open) {
                    report(&tx, &e);
                }
            }
            Command::WriteParams { path, changes } => {
                let _ = tx.send(Msg::Busy);
                if let Err(e) = do_write(&path, changes, &tx, &open) {
                    report(&tx, &e);
                }
            }
        }
    }
}

type OpenFn = dyn Fn() -> Result<BootProto<transport_hid::HidTransport>> + Send + Sync;

fn do_flash(
    path: &std::path::Path,
    manifest_path: Option<&std::path::Path>,
    tx: &Sender<Msg>,
    open: &OpenFn,
) -> Result<()> {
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
                let n = sc.apply(&mut patched, off)?;
                let _ = n;
            } else {
                return Err(Error::Refused(format!(
                    "sidecar {} does not match this image (hash/schema drift) --                      save the names again to rebuild it before flashing",
                    sidecar_path.display()
                )));
            }
        }
    }
    let mut p = open()?;
    let installed = p.check()?;
    let installed_app = p.dump(ea9up_core::consts::APP_BASE, patched.len())?;
    let matches = installed_app.starts_with(&patched)
        && installed_app[patched.len()..]
            .iter()
            .all(|&b| b == 0x00 || b == 0xFF);
    let manifest = match manifest_path {
        Some(mp) => {
            let m = ea9up_core::pseudo::Manifest::load(mp)?;
            m.verify_hash(path)?;
            Some(m)
        }
        None => None,
    };
    let version = ea9up_core::pseudo::start_version(manifest.as_ref(), installed, matches)?;
    let (ptx, prx) = mpsc::channel();
    p.set_progress(Some(Box::new(move |f| {
        let _ = ptx.send(f);
    })));
    let progress_tx = tx.clone();
    let pump = std::thread::spawn(move || {
        while let Ok(f) = prx.recv() {
            let _ = progress_tx.send(Msg::Progress(f));
        }
    });
    p.start(version)?;
    p.stream(&patched)?;
    drop(p);
    drop(tx.clone().send(Msg::ReplugWait));
    // verification after replug, same single-adapter contract
    let mut p2 = wait_replug(open)?;
    let expected_app = padded(&patched);
    pipeline::verify_write(&mut p2, &expected_app, &[], true)?;
    pump.join().ok();
    let _ = tx.send(Msg::VerifiedOk);
    Ok(())
}

fn do_write(
    path: &std::path::Path,
    changes: Vec<CfgChange>,
    tx: &Sender<Msg>,
    open: &OpenFn,
) -> Result<()> {
    let app = std::fs::read(path)?;
    let bundle_dir = std::env::temp_dir().join("ea9up-recovery");
    std::fs::create_dir_all(&bundle_dir)?;
    let expected: Vec<(u32, CfgValue)>;
    {
        let mut p = open()?;
        let st = pipeline::read_device(&mut p)?;
        let new_cfg = pipeline::apply_changes(&st, &changes)?;
        expected = ea9up_core::cfg::decode_region(&new_cfg)
            .into_iter()
            .map(|(t, v, _)| (t, v))
            .collect();
        pipeline::write_params(&mut p, &st, &app, &new_cfg, &bundle_dir)?;
    }
    let _ = tx.send(Msg::ReplugWait);
    let mut p2 = wait_replug(open)?;
    pipeline::verify_write(&mut p2, &padded(&app), &expected, true)?;
    let _ = tx.send(Msg::VerifiedOk);
    Ok(())
}

fn wait_replug(open: &OpenFn) -> Result<BootProto<transport_hid::HidTransport>> {
    // require the device to vanish first: an open that succeeds right away
    // may still be the boot transient whose reads are garbage
    let mut disconnected = false;
    for _ in 0..240 {
        match open() {
            Ok(p) if disconnected => {
                std::thread::sleep(Duration::from_millis(800));
                return Ok(p);
            }
            Ok(_) => std::thread::sleep(Duration::from_secs(1)),
            Err(Error::NoDevice) => {
                disconnected = true;
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::Timeout)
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // closing mid-write loses the verification step -- cancel the close
        // while any device operation is running
        if ctx.input(|i| i.viewport().close_requested()) && self.locked() {
            self.last_error = Some(t!("close_while_busy").to_string());
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.try_msg();
        if !matches!(self.phase, Phase::Idle) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(t!("app_title"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(if self.lang_zh { "English" } else { "中文" }).clicked() {
                        self.lang_zh = !self.lang_zh;
                        rust_i18n::set_locale(if self.lang_zh { "zh" } else { "en" });
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.device_section(ui);
            ui.add_space(8.0);
            self.flash_section(ui, ctx);
            ui.add_space(8.0);
            self.params_section(ui, ctx);
            if let Some(err) = &self.last_error {
                ui.add_space(8.0);
                ui.colored_label(
                    egui::Color32::DARK_RED,
                    format!("{}: {}", t!("error_label"), localize_error(err)),
                );
            }
        });
    }
}

impl App {
    fn device_section(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label(egui::RichText::new(t!("device").to_uppercase()).weak());
            ui.horizontal(|ui| {
                match (self.version, &self.phase) {
                    (Some(v), _) => {
                        ui.label(egui::RichText::new(format!("● {}", t!("connected"))).color(egui::Color32::DARK_GREEN));
                        ui.label(format!("{} {}.{}.{}", t!("firmware"), v.0, v.1, v.2));
                    }
                    (None, Phase::Idle) => {
                        ui.label(egui::RichText::new(format!("● {}", t!("no_device"))).color(egui::Color32::RED));
                    }
                    (None, _) => {
                        ui.label(t!("busy_checking"));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled(!self.locked(), egui::Button::new(t!("rescan")))
                        .clicked()
                        .then(|| self.cmd_tx.send(Command::Rescan).ok());
                });
            });
            if self.version.is_none() && matches!(self.phase, Phase::Idle) {
                ui.label(egui::RichText::new(t!("no_device_hint")).weak());
            }
            ui.label(egui::RichText::new(t!("camera_warning")).weak());
        });
    }

    fn flash_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.group(|ui| {
            ui.label(egui::RichText::new(t!("flash_section").to_uppercase()).weak());
            ui.horizontal(|ui| {
                let label = self
                    .image_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(.bin)".into());
                ui.label(label);
                if ui.add_enabled(!self.locked(), egui::Button::new(t!("browse"))).clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("bin", &["bin"]).pick_file() {
                        self.image_path = Some(p.clone());
                        self.sidecar_path = Some(p.with_file_name("ea9up.json"));
                        self.manifest_path =
                            PathBuf::from(p.with_file_name("manifest.json")).exists().then(|| {
                                p.with_file_name("manifest.json")
                            });
                        self.load_sidecar();
                    }
                }
            });
            ui.horizontal(|ui| {
                let mlabel = self
                    .manifest_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| t!("no_manifest").to_string());
                ui.label(mlabel);
                if ui.add_enabled(!self.locked(), egui::Button::new(t!("pick_manifest"))).clicked() {
                    self.manifest_path = rfd::FileDialog::new()
                        .add_filter("json", &["json"])
                        .pick_file();
                }
                ui.label(egui::RichText::new(t!("manifest_hint")).weak());
            });
            match self.phase {
                Phase::Working if self.progress > 0.0 => {
                    ui.add(egui::ProgressBar::new(self.progress.clamp(0.0, 1.0)).show_percentage());
                    ui.label(t!("flash_started"));
                }
                Phase::Replug => {
                    ui.label(t!("replug_wait"));
                }
                _ => {
                    ui.label(egui::RichText::new(t!("flash_warn")).weak());
                }
            }
            let flash_clicked = ui.add_enabled(
                !self.locked() && self.image_path.is_some(),
                egui::Button::new(egui::RichText::new(t!("flash_btn")).strong()),
            );
            if flash_clicked.clicked() {
                self.phase = Phase::Working;
                self.progress = 0.0;
                self.last_error = None;
                let path = self.image_path.clone().unwrap();
                let manifest = self.manifest_path.clone();
                self.cmd_tx.send(Command::Flash { path, manifest }).ok();
                ctx.request_repaint();
            }
        });
    }

    fn params_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.group(|ui| {
            ui.label(egui::RichText::new(t!("params_section").to_uppercase()).weak());
            if let Some(i) = self.device_lens {
                ui.label(t!("current_preset", stop = STOPS[i as usize]));
            }
            ui.horizontal(|ui| {
                ui.label(t!("choose_preset"));
                let selected = self.selected_preset.unwrap_or(11);
                egui::ComboBox::from_id_salt("preset")
                    .selected_text(format!("{} · {} mm", STOPS[selected], FOCALS[selected]))
                    .show_ui(ui, |ui| {
                        for (i, stop) in STOPS.iter().enumerate() {
                            ui.selectable_value(&mut self.selected_preset, Some(i), format!("{stop} · {} mm", FOCALS[i]));
                        }
                    });
                ui.label(t!("hardware_version"));
                egui::ComboBox::from_id_salt("hw")
                    .selected_text(format!("v{}", self.hw))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.hw, 2, "v2");
                        ui.selectable_value(&mut self.hw, 1, "v1");
                    });
            });
            if let Some(j) = &self.device_journal {
                let shown: Vec<String> = FOCALS
                    .iter()
                    .filter_map(|f| {
                        ea9up_core::cfg::journal_get(j, *f).map(|v| format!("{f} mm → {v}"))
                    })
                    .collect();
                if !shown.is_empty() {
                    ui.label(egui::RichText::new(shown.join("  ·  ")).weak());
                }
            }
            ui.add_space(4.0);
            ui.label(t!("preset_table_title"));
            let locked = self.locked();
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                egui::Grid::new("presets").striped(true).num_columns(4).show(ui, |ui| {
                    ui.strong(t!("col_stop"));
                    ui.strong(t!("col_focal"));
                    ui.strong(t!("col_name"));
                    ui.strong(t!("col_xpd"));
                    ui.end_row();
                    for (i, row) in self.rows.iter_mut().enumerate() {
                        ui.add_enabled(false, egui::Label::new(STOPS[i]));
                        ui.add_enabled(
                            !locked,
                            egui::TextEdit::singleline(&mut row.user_focal).desired_width(70.0),
                        );
                        ui.add_enabled(
                            !locked,
                            egui::TextEdit::singleline(&mut row.name).desired_width(260.0),
                        );
                        ui.add_enabled(
                            !locked,
                            egui::TextEdit::singleline(&mut row.xpd).desired_width(70.0),
                        );
                        ui.end_row();
                    }
                });
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!locked, egui::Button::new(t!("save_sidecar"))).clicked() {
                    self.save_sidecar();
                }
                let write_clicked = ui.add_enabled(
                    !locked && self.image_path.is_some(),
                    egui::Button::new(egui::RichText::new(t!("write_params_btn")).strong()),
                );
                if write_clicked.clicked() {
                    self.start_write(ctx);
                }
            });
        });
    }

    fn load_sidecar(&mut self) {
        let Some(sc_path) = self.sidecar_path.clone() else { return };
        let Some(image_path) = self.image_path.clone() else { return };
        let Ok(bytes) = std::fs::read(&image_path) else { return };
        if let Ok(Some(sc)) = Sidecar::load(&sc_path) {
            for (i, row) in self.rows.iter_mut().enumerate() {
                if let Some(e) = sc.entries.get(i) {
                    row.name = e.name.clone();
                    row.user_focal = e
                        .user_focal_mm
                        .map(|f| f.to_string())
                        .unwrap_or_else(|| FOCALS[i].to_string());
                }
            }
            return;
        }
        // no sidecar: fall back to the image's own names
        if let Ok(off) = lens_table::locate(&bytes) {
            if let Ok(names) = lens_table::names(&bytes, off) {
                for (i, row) in self.rows.iter_mut().enumerate() {
                    row.name = names.get(i).cloned().unwrap_or_default();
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
        let Ok(bytes) = std::fs::read(&image_path) else { return };
        let entries = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| SidecarEntry {
                select_av: lens_table::select_av(FOCALS[i]),
                focal_mm: FOCALS[i],
                name: r.name.clone(),
                user_focal_mm: r.user_focal.parse::<u16>().ok().filter(|f| *f != FOCALS[i]),
            })
            .collect();
        let sc = Sidecar {
            image_sha256: sha256(&bytes),
            schema: sidecar::SCHEMA,
            entries,
        };
        self.last_error = sc.save(&sc_path).err().map(|e| e.to_string());
    }

    fn start_write(&mut self, _ctx: &egui::Context) {
        let Some(image_path) = self.image_path.clone() else { return };
        // Validate every row BEFORE any byte leaves -- fail loud, name the row.
        let mut changes = Vec::new();
        if let Some(i) = self.selected_preset {
            if Some(i as u8) != self.device_lens {
                changes.push(CfgChange::SetLens(i as u8));
            }
        }
        if self.hw != self.device_hw.unwrap_or(self.hw) || self.device_hw.is_none() {
            changes.push(CfgChange::SetHw(self.hw));
        }
        for (i, row) in self.rows.iter().enumerate() {
            let user_focal = row.user_focal.trim().parse::<u16>().ok();
            if let Some(f) = user_focal {
                if f != FOCALS[i] {
                    self.last_error =
                        Some(t!("focal_mismatch_warn", user = f, preset = FOCALS[i]).to_string());
                    return;
                }
            }
            let xpd = row.xpd.trim();
            if !xpd.is_empty() {
                match xpd.parse::<u16>() {
                    Ok(v) if (200..=4095).contains(&v) => {
                        changes.push(CfgChange::SetExitPupil { focal: FOCALS[i], value: v });
                    }
                    _ => {
                        self.last_error =
                            Some(format!("{} ({})", t!("xpd_invalid"), STOPS[i]));
                        return;
                    }
                }
            }
        }
        if changes.is_empty() {
            self.last_error = Some(t!("nothing_to_write").to_string());
            return;
        }
        self.phase = Phase::Working;
        self.progress = 0.0;
        self.last_error = None;
        self.cmd_tx
            .send(Command::WriteParams { path: image_path, changes })
            .ok();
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

fn localize_error(raw: &str) -> String {
    // Error detail strings stay English (engineering detail); the classes a
    // user must act on get a localized lead-in so the recovery is readable.
    if raw.contains("may not open it") {
        return t!("err_permission").to_string();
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
        return t!("recovery_hint", path = "/tmp/ea9up-recovery/recovery.bin").to_string();
    }
    if raw.contains("does not match this image") {
        return t!("err_sidecar_drift").to_string();
    }
    raw.to_string()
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
