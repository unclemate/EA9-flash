//! Pseudo-image composition: the only way to change device parameters
//! without touching the bootloader.  The stream is linear and address-less
//! from APP_BASE, so writing the cfg region means composing
//! [app][0xFF pad][cfg] and flashing it like any firmware.  A bad write
//! leaves the bootloader intact -- reflash the recovery bundle and the
//! device is back -- which is why this path is acceptable at all.

use crate::consts::{APP_BASE, APP_MAX, CFG_BASE};
use crate::error::{Error, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Structural checks for ANY image about to be flashed, plain or pseudo:
/// plausible size, vector table sanity, and the lens table present exactly
/// once.  A garbage file flashed blind would overwrite a working adapter
/// with noise -- these checks run before a single byte leaves the host.
pub fn validate_app(app: &[u8]) -> Result<()> {
    if app.len() < 4096 {
        return Err(Error::BadImage(format!(
            "image is {} bytes -- too small to be EA9 firmware",
            app.len()
        )));
    }
    let sp = u32::from_le_bytes(app[0..4].try_into().unwrap());
    if !(0x2000_0000..=0x2000_4000).contains(&sp) {
        return Err(Error::BadImage(format!(
            "first word 0x{sp:08X} is not a valid initial stack pointer"
        )));
    }
    crate::lens_table::locate(app)?;
    Ok(())
}

/// [app][0xFF pad to the cfg base][new cfg region].
pub fn compose(app: &[u8], new_cfg: &[u8; 4096]) -> Result<Vec<u8>> {
    // compose keeps only the SP+size checks: write-params has already
    // proven the app matches the installed firmware byte-for-byte, and the
    // unit tests exercise compose on synthetic 100-byte images.
    if app.len() >= APP_MAX {
        return Err(Error::BadImage(format!(
            "app image is {} bytes; a pseudo-image needs it below 0x{:X}",
            app.len(),
            APP_MAX
        )));
    }
    let sp = u32::from_le_bytes(app[0..4].try_into().unwrap());
    if !(0x2000_0000..=0x2000_4000).contains(&sp) {
        return Err(Error::BadImage(format!(
            "first word 0x{sp:08X} is not a valid initial stack pointer"
        )));
    }
    let mut out = vec![0xFF; APP_MAX + 4096];
    out[..app.len()].copy_from_slice(app);
    let cfg_off = (CFG_BASE - APP_BASE) as usize;
    out[cfg_off..cfg_off + 4096].copy_from_slice(new_cfg);
    Ok(out)
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    /// The decimal triplet the bootloader records on START, stored parsed.
    #[serde(deserialize_with = "de_version")]
    pub version: (u8, u8, u8),
    pub sha256: String,
}

fn de_version<'de, D>(d: D) -> std::result::Result<(u8, u8, u8), D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: String = serde::Deserialize::deserialize(d)?;
    let p: Vec<&str> = s.split('.').collect();
    if p.len() != 3 {
        return Err(serde::de::Error::custom(format!(
            "manifest version {s:?} is not N.N.N"
        )));
    }
    let part = |x: &str| -> std::result::Result<u8, D::Error> {
        x.parse()
            .map_err(|_| serde::de::Error::custom(format!("bad version component {x:?}")))
    };
    Ok((part(p[0])?, part(p[1])?, part(p[2])?))
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Manifest> {
        let raw = std::fs::read_to_string(path)?;
        Self::from_bytes(&raw)
    }

    /// web: the manifest arrives as picked bytes, not a path
    pub fn from_bytes(raw: &str) -> Result<Manifest> {
        serde_json::from_str(raw).map_err(|e| Error::BadImage(format!("bad manifest: {e}")))
    }

    pub fn verify_hash(&self, image_path: &Path) -> Result<()> {
        let bytes = std::fs::read(image_path)?;
        self.verify_hash_bytes(&bytes)
    }

    pub fn verify_hash_bytes(&self, bytes: &[u8]) -> Result<()> {
        let got = format!("{:x}", Sha256::digest(&bytes));
        if got != self.sha256 {
            return Err(Error::BadImage(format!(
                "image hash {} does not match the manifest's {}",
                got, self.sha256
            )));
        }
        Ok(())
    }

    pub fn matches_installed(&self, installed: (u8, u8, u8)) -> bool {
        self.version == installed
    }
}

/// The START triplet is the only channel that tells the device which
/// version it now runs, so it must come from the manifest.  Echoing the
/// installed version is allowed only when the image is proven identical to
/// what already runs -- otherwise the reported version freezes forever.
pub fn start_version(
    manifest: Option<&Manifest>,
    installed: (u8, u8, u8),
    image_hash_matches_installed: bool,
) -> Result<(u8, u8, u8)> {
    if let Some(m) = manifest {
        return Ok(m.version);
    }
    if image_hash_matches_installed {
        return Ok(installed);
    }
    Err(Error::Refused(
        "no manifest and the image is not the installed one -- supply a \
         manifest or START would record a wrong firmware version"
            .into(),
    ))
}

/// STOCK images: no modded lens-table layout to find, no sidecar.  Keep the
/// checks that guard against garbage -- at least one page, a valid initial
/// stack pointer, no more than the stock app span (consts.rs).  cli --raw
/// and the web flasher's stock entry share this.
pub fn validate_stock_app(app: &[u8]) -> Result<()> {
    if app.len() < 4096 {
        return Err(Error::BadImage(format!(
            "image is {} bytes -- too small to be EA9 firmware",
            app.len()
        )));
    }
    let sp = u32::from_le_bytes(app[0..4].try_into().unwrap());
    if !(0x2000_0000..=0x2000_4000).contains(&sp) {
        return Err(Error::BadImage(format!(
            "first word 0x{sp:08X} is not a valid initial stack pointer"
        )));
    }
    if app.len() > crate::consts::STOCK_APP_SPAN {
        return Err(Error::BadImage(format!(
            "image is {} bytes; a stock image must stay within the stock \
             app span 0x{:X}",
            app.len(),
            crate::consts::STOCK_APP_SPAN
        )));
    }
    Ok(())
}

#[cfg(test)]
mod stock_tests {
    use super::*;

    fn app_with_sp(sp: u32) -> Vec<u8> {
        let mut app = vec![0u8; 4096];
        app[0..4].copy_from_slice(&sp.to_le_bytes());
        app
    }

    #[test]
    fn stock_validation_accepts_a_plain_image_with_a_valid_sp() {
        validate_stock_app(&app_with_sp(0x2000_2AB0)).unwrap();
    }

    #[test]
    fn stock_validation_rejects_a_garbage_stack_pointer() {
        assert!(validate_stock_app(&app_with_sp(0)).is_err());
    }

    #[test]
    fn stock_validation_rejects_an_image_smaller_than_one_page() {
        assert!(validate_stock_app(&[0u8; 4095]).is_err());
    }

    #[test]
    fn stock_validation_rejects_an_image_past_the_stock_span() {
        let mut app = app_with_sp(0x2000_2AB0);
        app.resize(crate::consts::STOCK_APP_SPAN + 1, 0xFF);
        assert!(validate_stock_app(&app).is_err());
    }
}
