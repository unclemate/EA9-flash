//! The real HID transport.  Thin on purpose: exercised on hardware only,
//! the mock covers every behaviour the unit tests need.

use crate::error::{Error, Result};
use crate::transport::Transport;
use hidapi::HidDevice;

pub struct HidTransport {
    dev: HidDevice,
}

/// One shared hidapi context: `HidApi::new()` enumerates every HID device
/// (each hidraw node gets opened to read strings), which makes each scan
/// slower the more HID devices the system has.  A cached instance plus a
/// VID:PID-filtered `add_devices` re-enumeration mirrors the win_updater's
/// SetupAPI approach and keeps repeated scans fast.
fn api() -> Result<std::sync::MutexGuard<'static, hidapi::HidApi>> {
    static API: std::sync::OnceLock<std::sync::Mutex<hidapi::HidApi>> = std::sync::OnceLock::new();
    let mutex = API.get_or_init(|| {
        std::sync::Mutex::new(hidapi::HidApi::new().expect("hidapi init"))
    });
    mutex.lock().map_err(|_| Error::Protocol("HID: api lock poisoned".into()))
}

/// Open the (exactly one) adapter by VID/PID.  Errors name the remedy.
pub fn open(vid: u16, pid: u16) -> Result<HidTransport> {
    let mut api = api()?;
    let _ = api.reset_devices(); // clear stale entries from previous scans
    api.add_devices(vid, pid).map_err(|e| {
        // the device can vanish between listing and descriptor read
        // (ioctl(GRDESCSIZE) on a gone hidraw node) -- that is a plain
        // disconnect, not a protocol failure
        if vanished(&e.to_string()) { Error::NoDevice } else { hid_err(e) }
    })?;
    let mut found = Vec::new();
    for d in api.device_list() {
        if d.vendor_id() == vid && d.product_id() == pid {
            if let Ok(path) = d.path().to_str() {
                found.push(path.to_string());
            }
        }
    }
    match found.len() {
        0 => return Err(Error::NoDevice),
        1 => {}
        _ => return Err(Error::MultipleDevices(found)),
    }
    log::debug!("HID open: opening path {:?}", found[0]);
    // open the enumerated PATH, not vid/pid again: on Windows one physical
    // device can list several HID collections, so a vid/pid re-open would
    // race whichever entry hidapi picks first
    let dev = api
        .open_path(std::ffi::CString::new(found[0].clone()).unwrap().as_c_str())
        .map_err(classify_open_err)?;
    Ok(HidTransport { dev })
}

/// Error texts that mean "the device is gone": enumeration raced a removal.
fn vanished(s: &str) -> bool {
    let s = s.to_lowercase();
    s.contains("not a hidraw device")
        || s.contains("grdescsize")
        || s.contains("no such device")
        || s.contains("hid device unplugged")
}

/// Replug settle time: Windows HID re-enumeration is slower than Linux
/// hidraw, so the "device is back and readable" pause is longer there.
pub fn replug_settle() -> std::time::Duration {
    if cfg!(target_os = "windows") {
        std::time::Duration::from_millis(3000)
    } else {
        std::time::Duration::from_millis(800)
    }
}

/// Map open failures to the right error class.  The "permission" wording is
/// Linux's; macOS (TCC) and Windows word denials differently.
fn classify_open_err(e: hidapi::HidError) -> Error {
    if vanished(&e.to_string()) {
        return Error::NoDevice;
    }
    let s = e.to_string().to_lowercase();
    let denied = s.contains("permission")
        || s.contains("access denied")
        || s.contains("access is denied")
        || s.contains("may not open")
        || (cfg!(target_os = "macos") && (s.contains("iohid") || s.contains("not opened")))
        || (cfg!(target_os = "windows") && s.contains("in use by another"));
    if denied { Error::Permission } else { hid_err(e) }
}

fn hid_err(e: hidapi::HidError) -> Error {
    Error::Protocol(format!("HID: {e}"))
}

impl Transport for HidTransport {
    async fn send(&mut self, payload: &[u8]) -> Result<()> {
        // Unnumbered reports: the kernel strips the leading 0x00 report id.
        let mut buf = [0u8; 65];
        buf[1..1 + payload.len().min(64)]
            .copy_from_slice(&payload[..payload.len().min(64)]);
        let n = self.dev.write(&buf).map_err(hid_err)?;
        if n != buf.len() {
            return Err(Error::Protocol(format!("HID short write: {n}")));
        }
        Ok(())
    }

    async fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]> {
        let mut buf = [0u8; 64];
        let n = self
            .dev
            .read_timeout(&mut buf, timeout_ms.max(1) as i32)
            .map_err(hid_err)?;
        match n {
            0 => Err(Error::Timeout),
            64 => Ok(buf),
            n => Err(Error::Protocol(format!("HID short read: {n}"))),
        }
    }
}
