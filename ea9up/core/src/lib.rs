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
}
pub mod bootproto;
pub mod transport;
pub mod transport_hid;
pub mod cfg;
pub mod pseudo;
pub mod lens_table;
pub mod pipeline;
pub mod sidecar;
