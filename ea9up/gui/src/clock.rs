//! wasm 的 std 时间源（Instant/SystemTime）会 panic；统一用"毫秒时钟"做
//! UI 计时（不要求严格单调，只在秒级间隔上使用）。

#[cfg(not(target_arch = "wasm32"))]
pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

#[cfg(target_arch = "wasm32")]
pub fn now_ms() -> f64 {
    js_sys::Date::now()
}
