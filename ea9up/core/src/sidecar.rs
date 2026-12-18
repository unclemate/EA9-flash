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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub image_sha256: String,
    pub schema: u32,
    pub entries: Vec<SidecarEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarEntry {
    pub select_av: u16,
    pub focal_mm: u16,
    pub name: String,
    /// The user's lens for this slot, as typed in the UI.  Slot identity
    /// (select_av, focal_mm) stays the stock pair -- but apply() patches
    /// this value into the table, and the firmware keys its cfg lookups by
    /// it, so the host must key cfg writes by it too.
    #[serde(default)]
    pub user_focal_mm: Option<u16>,
    /// The user's dial stop for this slot, as a dial code typed as an
    /// f-number in the UI.  Slot identity stays the stock pair; this only
    /// rekeys which dial position selects the preset (must stay unique).
    #[serde(default)]
    pub user_select_av: Option<u16>,
}

impl Sidecar {
    /// The focal this slot carries once patched: the user's, else stock.
    pub fn effective_focal(e: &SidecarEntry, idx: usize) -> u16 {
        e.user_focal_mm.unwrap_or(FOCALS[idx])
    }

    /// Refuse a table whose dial codes collide or leave the dial grid --
    /// two slots on one AV would make the later one unreachable, and the
    /// hw-switch code selects no preset at all.
    pub fn validate(&self) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for (i, e) in self.entries.iter().enumerate() {
            let av = e.user_select_av.unwrap_or(lens_table::select_av(FOCALS[i]));
            if av < 4096 || av == lens_table::HW_SWITCH_AV {
                return Err(Error::BadImage(format!(
                    "slot {i}: dial code 0x{av:04X} is not a usable preset AV"
                )));
            }
            if av < 4096 {
                return Err(Error::BadImage(format!("slot {i}: dial code 0x{av:04X} is below the dial grid")));
            }
            if !seen.insert(av) {
                return Err(Error::BadImage(format!(
                    "slot {i}: dial code 0x{av:04X} is already claimed by another preset"
                )));
            }
        }
        Ok(())
    }

    /// (names, focals, dial stops) that differ from the compiled table --
    /// the counts a flash report should mention.
    pub fn applied_counts(&self) -> (usize, usize, usize) {
        let names = self
            .entries
            .iter()
            .enumerate()
            .filter(|&(i, e)| e.name != format!("preset {i}"))
            .count();
        let focals = self.entries.iter().filter(|e| e.user_focal_mm.is_some()).count();
        let stops = self.entries.iter().filter(|e| e.user_select_av.is_some()).count();
        (names, focals, stops)
    }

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

    /// Patch every entry's name, user focal and user dial stop into the
    /// table at `off`; returns the count of entries applied.  Refuses a
    /// table whose dial codes collide or leave the grid BEFORE any byte
    /// changes, so production callers cannot bypass `validate`.
    pub fn apply(&self, app: &mut [u8], off: usize) -> Result<usize> {
        self.validate()?;
        let mut n = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if e.focal_mm == FOCALS[i] && e.select_av == lens_table::select_av(FOCALS[i]) {
                lens_table::patch_name(app, off, i, &e.name)?;
                if let Some(f) = e.user_focal_mm {
                    lens_table::patch_focal(app, off, i, f)?;
                }
                if let Some(av) = e.user_select_av {
                    lens_table::patch_select_av(app, off, i, av)?;
                }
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
