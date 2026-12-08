//! Lens-name edits persisted beside the image.  The sidecar is bound to
//! the exact image it was edited against (sha256) and to each slot's
//! (select_av, focal_mm) pair: applying stale names to a rebuilt image
//! whose slots moved would show the wrong name on the camera.

use crate::error::{Error, Result};
use crate::lens_table::{self, FOCALS};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;

pub const SCHEMA: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
pub struct Sidecar {
    pub image_sha256: String,
    pub schema: u32,
    pub entries: Vec<SidecarEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SidecarEntry {
    pub select_av: u16,
    pub focal_mm: u16,
    pub name: String,
    /// The user's lens for this slot, as typed in the UI.  Slot identity is
    /// still (select_av, focal_mm) -- this is display metadata and the
    /// label the user recognizes; it does not rekey the compiled table.
    #[serde(default)]
    pub user_focal_mm: Option<u16>,
}

impl Sidecar {
    pub fn load(path: &Path) -> Result<Option<Sidecar>> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|e| Error::BadImage(format!("bad sidecar {}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let raw = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(raw.as_bytes())?;
        f.sync_all()?;
        drop(f);
        // Windows rename cannot replace an existing file -- remove first.
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// True when this sidecar may be applied to `app`: it was saved against
    /// the same image (hash) and every entry still names its table slot
    /// (the pair drifts if a rebuild reordered the presets).
    pub fn can_apply(&self, image_sha256: &str, app: &[u8]) -> bool {
        if self.schema != SCHEMA || self.image_sha256 != image_sha256 {
            return false;
        }
        if self.entries.len() != FOCALS.len() {
            return false;
        }
        self.entries
            .iter()
            .enumerate()
            .all(|(i, e)| e.focal_mm == FOCALS[i] && e.select_av == lens_table::select_av(FOCALS[i]))
            || {
                let _ = app;
                false
            }
    }

    /// Patch every entry's name into the table at `off`; returns the count.
    /// Check `can_apply` first -- apply trusts its caller.
    pub fn apply(&self, app: &mut [u8], off: usize) -> Result<usize> {
        let mut n = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if e.focal_mm == FOCALS[i] && e.select_av == lens_table::select_av(FOCALS[i]) {
                lens_table::patch_name(app, off, i, &e.name)?;
                n += 1;
            }
        }
        Ok(n)
    }
}

/// The hash the sidecar binds to -- callers compute it over the image file.
pub fn image_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
