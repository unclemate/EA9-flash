//! The real HID transport.  Thin on purpose: exercised on hardware only,
//! the mock covers every behaviour the unit tests need.

use crate::error::{Error, Result};
use crate::transport::Transport;
use hidapi::HidDevice;

pub struct HidTransport {
    dev: HidDevice,
}

/// Open the (exactly one) adapter by VID/PID.  Errors name the remedy.
pub fn open(vid: u16, pid: u16) -> Result<HidTransport> {
    let api = hidapi::HidApi::new().map_err(hid_err)?;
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
    let dev = api.open(vid, pid).map_err(|e| match &e {
        hidapi::HidError::HidApiError { .. } if e.to_string().to_lowercase().contains("permission") => {
            Error::Permission
        }
        _ => hid_err(e),
    })?;
    Ok(HidTransport { dev })
}

fn hid_err(e: hidapi::HidError) -> Error {
    Error::Protocol(format!("HID: {e}"))
}

impl Transport for HidTransport {
    fn send(&mut self, payload: &[u8]) -> Result<()> {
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

    fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]> {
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
