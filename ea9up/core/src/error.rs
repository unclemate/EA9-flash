//! Errors carry the failed step and the recovery action in their text:
//! this tool talks to hardware, and a silent default is never acceptable.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no adapter found (0483:575A) -- plug it in, or install the udev rule and replug on Linux")]
    NoDevice,
    #[error("the adapter is there but this user may not open it -- install the udev rule (ea9up/99-ea9up.rules) and replug, or run under sudo")]
    Permission,
    #[error("multiple adapters found: {0:?} -- unplug all but one")]
    MultipleDevices(Vec<String>),
    #[error("device stopped answering (timeout)")]
    Timeout,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("not a valid EA9 firmware image: {0}")]
    BadImage(String),
    #[error("operation refused: {0}")]
    Refused(String),
    #[error("flash write failed at 0x{addr:08x} (app+0x{offset:x}) -- reflash the saved recovery bundle to restore the device")]
    Verify { addr: u32, offset: usize },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
