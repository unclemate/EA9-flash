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

/// [app][0xFF pad to the cfg base][new cfg region].
pub fn compose(app: &[u8], new_cfg: &[u8; 4096]) -> Result<Vec<u8>> {
    if app.len() >= APP_MAX {
        return Err(Error::BadImage(format!(
            "app image is {} bytes; a pseudo-image needs it below 0x{:X}",
            app.len(),
            APP_MAX
        )));
    }
    // A garbage file flashed blind would overwrite a working adapter with
    // noise -- the vector table is the cheapest structural check.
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

fn parse_version_str(s: &str) -> Result<(u8, u8, u8)> {
    let p: Vec<&str> = s.split('.').collect();
    if p.len() != 3 {
        return Err(Error::BadImage(format!("manifest version {s:?} is not N.N.N")));
    }
    Ok((
        p[0].parse().map_err(bad_ver)?,
        p[1].parse().map_err(bad_ver)?,
        p[2].parse().map_err(bad_ver)?,
    ))
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Manifest> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| Error::BadImage(format!("bad manifest: {e}")))
    }

    pub fn verify_hash(&self, image_path: &Path) -> Result<()> {
        let bytes = std::fs::read(image_path)?;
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

fn bad_ver(_: std::num::ParseIntError) -> Error {
    Error::BadImage("manifest version component is not a number".into())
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
