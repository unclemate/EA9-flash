//! The WebHID transport (wasm only).  Thin over gui/web/bridge.js: the JS
//! side owns timeouts and the close/reopen handle discipline; this maps
//! promises to `Transport` and JS errors to `Error`.

use crate::error::{Error, Result};
use crate::transport::Transport;
use js_sys::Uint8Array;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = window, js_name = ea9upBridge)]
    type Bridge;
    #[wasm_bindgen(method, js_name = connect)]
    fn connect(this: &Bridge, vid: u32, pid: u32) -> js_sys::Promise;
    #[wasm_bindgen(method, js_name = send)]
    fn send(this: &Bridge, dev: &JsValue, bytes: &[u8]) -> js_sys::Promise;
    #[wasm_bindgen(method, js_name = recv)]
    fn recv(this: &Bridge, dev: &JsValue, timeout_ms: u32) -> js_sys::Promise;
    #[wasm_bindgen(method, js_name = close)]
    fn close(this: &Bridge, dev: &JsValue) -> js_sys::Promise;
    #[wasm_bindgen(method, js_name = reopen)]
    fn reopen(this: &Bridge, dev: &JsValue) -> js_sys::Promise;
    #[wasm_bindgen(method, js_name = reacquire)]
    fn reacquire(this: &Bridge, vid: u32, pid: u32) -> js_sys::Promise;
}

fn bridge() -> Bridge {
    js_sys::global()
        .dyn_into::<js_sys::Object>()
        .ok()
        .and_then(|g| js_sys::Reflect::get(&g, &"ea9upBridge".into()).ok())
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| v.unchecked_into::<Bridge>())
        .expect("ea9upBridge missing -- load web/bridge.js before the wasm module")
}

fn js_err(v: JsValue, step: &str) -> Error {
    let text = v.as_string().unwrap_or_else(|| format!("{v:?}"));
    Error::Protocol(format!("WebHID {step}: {text}"))
}

pub struct WebHidTransport {
    b: Bridge,
    dev: JsValue,
}

/// Ask the user (via the bridge's requestDevice, inside a UI gesture) to
/// pick the adapter; `null` bridge result = user cancelled / not found.
pub async fn request_connect(vid: u32, pid: u32) -> Result<WebHidTransport> {
    let b = bridge();
    let dev = JsFuture::from(b.connect(vid, pid)).await.map_err(|e| js_err(e, "connect"))?;
    if dev.is_null() || dev.is_undefined() {
        return Err(Error::NoDevice);
    }
    Ok(WebHidTransport { b, dev })
}

/// The device handle is a JS reference -- cloning shares it (cheap); the
/// slot in the GUI's thread-local stays the authoritative copy.
impl Clone for WebHidTransport {
    fn clone(&self) -> Self {
        WebHidTransport { b: bridge(), dev: self.dev.clone() }
    }
}

/// After a physical replug: pick the already-authorized device back up
/// from `getDevices()` (no prompt); null = it has not come back yet.
pub async fn reacquire(vid: u32, pid: u32) -> Result<WebHidTransport> {
    let b = bridge();
    let dev = JsFuture::from(b.reacquire(vid, pid)).await.map_err(|e| js_err(e, "reacquire"))?;
    if dev.is_null() || dev.is_undefined() {
        return Err(Error::NoDevice);
    }
    Ok(WebHidTransport { b, dev })
}

impl WebHidTransport {
    /// The fresh-handle discipline: discard the session (pending reads and
    /// in-flight reports dropped by the bridge), reopen, never reuse a
    /// handle that has done READs for START+stream.
    pub async fn fresh_handle(&mut self) -> Result<()> {
        JsFuture::from(self.b.close(&self.dev)).await.map_err(|e| js_err(e, "close"))?;
        JsFuture::from(self.b.reopen(&self.dev)).await.map_err(|e| js_err(e, "reopen"))?;
        Ok(())
    }
}

impl Transport for WebHidTransport {
    async fn send(&mut self, payload: &[u8]) -> Result<()> {
        // bridge zero-pads to 64; pass the payload straight through
        JsFuture::from(self.b.send(&self.dev, payload))
            .await
            .map(|_| ())
            .map_err(|e| js_err(e, "send"))
    }

    async fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]> {
        let v = JsFuture::from(self.b.recv(&self.dev, timeout_ms.max(1)))
            .await
            .map_err(|e| js_err(e, "recv"))?;
        if v.is_null() || v.is_undefined() {
            return Err(Error::Timeout);
        }
        let arr = Uint8Array::from(v);
        if arr.byte_length() != 64 {
            return Err(Error::Protocol(format!("HID short read: {}", arr.byte_length())));
        }
        let mut out = [0u8; 64];
        arr.copy_to(&mut out);
        Ok(out)
    }
}
