//! Params library: named presets of the editable table (rows + hw_sel)
//! persisted to browser localStorage. Pure JSON logic here is native-testable;
//! the localStorage glue is wasm-only.

use std::collections::BTreeMap;

use ea9up_core::lens_table::{self, FOCALS};

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const LS_KEY: &str = "ea9up.params_library";

#[derive(Debug, Clone, PartialEq)]
pub struct StoredRow {
    pub idx: usize,
    pub stop: String,
    pub user_focal: String,
    pub name: String,
    pub xpd: String,
    pub scale: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub hw_sel: u32,
    pub rows: Vec<StoredRow>,
}


fn row_has_data(r: &crate::ui::RowEdit, i: usize) -> bool {
    let focal_default = FOCALS[i].to_string();
    let stop_default = crate::ui::stop_label(lens_table::select_av(FOCALS[i]));
    !r.name.trim().is_empty()
        || !r.xpd.trim().is_empty()
        || !r.scale.trim().is_empty()
        || r.user_focal.trim() != focal_default
        || r.stop.trim() != stop_default
}

pub fn rows_to_preset(rows: &[crate::ui::RowEdit], hw_sel: u32) -> Preset {
    Preset {
        hw_sel,
        rows: rows
            .iter()
            .enumerate()
            .filter(|(i, r)| row_has_data(r, *i))
            .map(|(i, r)| StoredRow {
                idx: i,
                stop: r.stop.clone(),
                user_focal: r.user_focal.clone(),
                name: r.name.clone(),
                xpd: r.xpd.clone(),
                scale: r.scale.clone(),
            })
            .collect(),
    }
}

/// Reset every row to the firmware defaults, then fill the preset rows back
/// in by slot index (out-of-range idx ignored).
pub fn apply_preset(preset: &Preset, rows: &mut [crate::ui::RowEdit], hw_sel_out: &mut u32) {
    for (i, r) in rows.iter_mut().enumerate() {
        r.user_focal = FOCALS[i].to_string();
        r.stop = crate::ui::stop_label(lens_table::select_av(FOCALS[i]));
        r.name.clear();
        r.xpd.clear();
        r.scale.clear();
    }
    for s in &preset.rows {
        if let Some(r) = rows.get_mut(s.idx) {
            r.stop = s.stop.clone();
            r.user_focal = s.user_focal.clone();
            r.name = s.name.clone();
            r.xpd = s.xpd.clone();
            r.scale = s.scale.clone();
        }
    }
    *hw_sel_out = preset.hw_sel;
}

pub fn library_to_json(map: &BTreeMap<String, Preset>) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    for (name, p) in map {
        obj.insert(
            name.clone(),
            serde_json::json!({
                "hw_sel": p.hw_sel,
                "rows": p.rows.iter().map(|r| serde_json::json!({
                    "idx": r.idx, "stop": r.stop, "user_focal": r.user_focal,
                    "name": r.name, "xpd": r.xpd, "scale": r.scale,
                })).collect::<Vec<_>>(),
            }),
        );
    }
    serde_json::Value::Object(obj)
}

/// Top-level parse failure -> empty library; one broken preset is skipped
/// whole (missing/invalid rows or any bad row), the rest survive.
pub fn library_from_json(v: &serde_json::Value) -> BTreeMap<String, Preset> {
    let mut out = BTreeMap::new();
    let Some(obj) = v.as_object() else { return out };
    for (name, pv) in obj {
        let Some(hw_sel) = pv.get("hw_sel").and_then(|x| x.as_u64()).filter(|h| *h == 1 || *h == 2) else { continue };
        let Some(rows_json) = pv.get("rows").and_then(|x| x.as_array()) else { continue };
        let mut rows = Vec::with_capacity(rows_json.len());
        let mut ok = true;
        for rv in rows_json {
            let (Some(idx), Some(stop), Some(user_focal), Some(name), Some(xpd), Some(scale)) = (
                rv.get("idx").and_then(|x| x.as_u64()),
                rv.get("stop").and_then(|x| x.as_str()),
                rv.get("user_focal").and_then(|x| x.as_str()),
                rv.get("name").and_then(|x| x.as_str()),
                rv.get("xpd").and_then(|x| x.as_str()),
                rv.get("scale").and_then(|x| x.as_str()),
            ) else {
                ok = false;
                break;
            };
            let Some(idx) = rv.get("idx").and_then(|x| x.as_u64()).filter(|i| *i < FOCALS.len() as u64).map(|i| i as usize) else {
                ok = false;
                break;
            };
            rows.push(StoredRow {
                idx,
                stop: stop.into(),
                user_focal: user_focal.into(),
                name: name.into(),
                xpd: xpd.into(),
                scale: scale.into(),
            });
        }
        if ok {
            out.insert(name.clone(), Preset { hw_sel: hw_sel as u32, rows });
        }
    }
    out
}

/// Read errors (e.g. privacy mode) are surfaced to the caller, not swallowed.
#[cfg(target_arch = "wasm32")]
pub fn load_library() -> Result<BTreeMap<String, Preset>, String> {
    let storage = web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| "localStorage unavailable".to_string())?;
    match storage.get_item(LS_KEY) {
        Ok(Some(text)) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => Ok(library_from_json(&v)),
            Err(e) => Err(format!("library json: {e}")),
        },
        Ok(None) => Ok(BTreeMap::new()),
        Err(e) => Err(format!("localStorage read failed: {e:?}")),
    }
}

#[cfg(target_arch = "wasm32")]
pub fn save_library(map: &BTreeMap<String, Preset>) -> Result<(), String> {
    let storage = web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| "localStorage unavailable".to_string())?;
    storage
        .set_item(LS_KEY, &library_to_json(map).to_string())
        .map_err(|e| format!("localStorage write failed: {e:?}"))
}


#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn default_rows() -> Vec<crate::ui::RowEdit> {
        FOCALS
            .iter()
            .map(|f| crate::ui::RowEdit {
                user_focal: f.to_string(),
                stop: crate::ui::stop_label(lens_table::select_av(*f)),
                name: String::new(),
                xpd: String::new(),
                scale: String::new(),
            })
            .collect()
    }

    #[test]
    fn roundtrip_preserves_library() {
        let mut lib = BTreeMap::new();
        let mut rows = default_rows();
        rows[0].name = "深瞳".into();
        rows[2].xpd = "12.5".into();
        lib.insert("a".into(), rows_to_preset(&rows, 2));
        lib.insert("b".into(), Preset { hw_sel: 1, rows: vec![] });
        let back = library_from_json(&library_to_json(&lib));
        assert_eq!(back, lib);
    }

    #[test]
    fn broken_preset_skipped_others_survive() {
        let json = serde_json::json!({
            "good": {"hw_sel": 2, "rows": []},
            "bad": {"hw_sel": "two", "rows": []},
        });
        let lib = library_from_json(&json);
        assert_eq!(lib.len(), 1);
        assert!(lib.contains_key("good"));
    }

    #[test]
    fn non_object_json_gives_empty_library() {
        assert!(library_from_json(&serde_json::json!([1, 2])).is_empty());
    }

    #[test]
    fn rows_to_preset_keeps_only_data_rows_with_index() {
        let mut rows = default_rows();
        rows[3].scale = "1.2".into();
        let p = rows_to_preset(&rows, 2);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].idx, 3);
        assert_eq!(p.rows[0].scale, "1.2");
    }

    #[test]
    fn apply_preset_clears_unstored_rows_and_fills_by_idx() {
        let mut rows = default_rows();
        rows[1].name = "stale".into();
        let p = Preset {
            hw_sel: 1,
            rows: vec![StoredRow {
                idx: 2,
                stop: "2.8".into(),
                user_focal: "35".into(),
                name: "new".into(),
                xpd: "11".into(),
                scale: "1.0".into(),
            }],
        };
        let mut hw = 2;
        apply_preset(&p, &mut rows, &mut hw);
        assert_eq!(hw, 1);
        assert!(rows[1].name.is_empty(), "unstored row reset to blank");
        assert_eq!(rows[2].name, "new");
        assert_eq!(rows[2].user_focal, "35");
        assert_eq!(rows[0].user_focal, FOCALS[0].to_string());
        // out-of-range idx is ignored, no panic
        let bad = Preset { hw_sel: 2, rows: vec![StoredRow { idx: 99, stop: String::new(), user_focal: String::new(), name: "x".into(), xpd: String::new(), scale: String::new() }] };
        apply_preset(&bad, &mut rows, &mut hw);
    }
}

#[cfg(test)]
mod fix_tests {
    use super::*;

    #[test]
    fn preset_without_rows_key_is_skipped() {
        let lib = library_from_json(&serde_json::json!({
            "bad": {"hw_sel": 2},
            "good": {"hw_sel": 2, "rows": []},
        }));
        assert_eq!(lib.len(), 1);
        assert!(lib.contains_key("good"));
    }

    #[test]
    fn preset_with_one_invalid_row_is_skipped_entirely() {
        let lib = library_from_json(&serde_json::json!({
            "good": {"hw_sel": 2, "rows": [
                {"idx": 0, "stop": "2.8", "user_focal": "24", "name": "n", "xpd": "12", "scale": "1"}]},
            "bad": {"hw_sel": 2, "rows": [
                {"idx": 0, "stop": "2.8", "user_focal": "24", "name": "n", "scale": "1"}]},
        }));
        assert_eq!(lib.len(), 1);
        assert!(lib.contains_key("good"));
    }

    #[test]
    fn oversized_idx_and_invalid_hw_sel_rejected() {
        let lib = library_from_json(&serde_json::json!({
            "big": {"hw_sel": 2, "rows": [
                {"idx": 4294967296u64, "stop": "2.8", "user_focal": "24", "name": "n", "xpd": "12", "scale": "1"}]},
            "hw": {"hw_sel": 7, "rows": []},
        }));
        assert!(lib.is_empty());
    }
}

#[cfg(test)]
mod refix_tests {
    use super::tests::default_rows;
    use super::*;

    #[test]
    fn focal_only_edit_is_persisted() {
        let mut rows = default_rows();
        rows[0].user_focal = "50".into();
        let p = rows_to_preset(&rows, 2);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].idx, 0);
        assert_eq!(p.rows[0].user_focal, "50");
    }

    #[test]
    fn stop_only_edit_is_persisted() {
        let mut rows = default_rows();
        rows[1].stop = "8".into();
        let p = rows_to_preset(&rows, 2);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].idx, 1);
    }

    #[test]
    fn untouched_rows_still_filtered() {
        let rows = default_rows();
        assert!(rows_to_preset(&rows, 2).rows.is_empty());
    }
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn name_validation() {
        assert!(super::valid_preset_name("库1").is_err());
        assert!(super::valid_preset_name("v3 lens").is_ok());
        assert!(super::valid_preset_name("a-1_2.3").is_ok());
        assert!(super::valid_preset_name("  ").is_err());
        assert!(super::valid_preset_name("").is_err());
        let long = "x".repeat(41);
        assert!(super::valid_preset_name(&long).is_err());
    }
}

/// Preset names are rendered with the subset font (no CJK glyphs), so
/// restrict to printable ASCII; trim + length-cap here.
pub fn valid_preset_name(name: &str) -> Result<String, String> {
    let t = name.trim();
    if t.is_empty() {
        return Err("empty".into());
    }
    if t.chars().any(|c| !c.is_ascii() || !c.is_ascii_graphic() && c != ' ') {
        return Err("charset".into());
    }
    if t.chars().count() > 40 {
        return Err("length".into());
    }
    Ok(t.to_string())
}
