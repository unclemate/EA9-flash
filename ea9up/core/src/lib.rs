pub mod consts;
pub mod error;

pub use error::{Error, Result};

#[cfg(test)]
mod tests {
    // The pseudo-image composer rests on this one subtraction; a wrong
    // value here writes the cfg region over the wrong flash pages.
    #[test]
    fn app_span_reaches_exactly_to_the_cfg_region() {
        assert_eq!(super::consts::CFG_BASE - super::consts::APP_BASE, 0x17000);
        assert_eq!(super::consts::APP_MAX, 0x17000);
    }

    // The sweep decode must mirror the firmware's packing exactly
    // (lens_cal.c persist), or the reported round/candidate lies.
    #[test]
    fn cal_sweep_decode_matches_firmware_packing() {
        let v1 = 35u32 | 3 << 9 | 1 << 13 | 1 << 14 | 2 << 15 | 650 << 20;
        let s = super::cfg::decode_cal_sweep(v1, 12_345);
        assert_eq!(
            s,
            super::cfg::CalSweep {
                focal: 35,
                idx: 3,
                fresh: true,
                idle: 2,
                best: 650,
                best_score: 12_345,
                qualified: true
            }
        );
    }
}
pub mod bootproto;
pub mod transport;
#[cfg(feature = "native-hid")]
pub mod transport_hid;
#[cfg(target_arch = "wasm32")]
pub mod transport_web;
pub mod cfg;
pub mod pseudo;
pub mod lens_db;
pub mod lens_table;
pub mod pipeline;
pub mod sidecar;

/// Native callers (cli, gui worker threads) drive the async protocol with
/// this; the wasm build awaits futures natively instead.
pub use futures_executor::block_on;
