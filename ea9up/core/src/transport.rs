//! The byte pipe under the protocol: a real HID device, or a mock that
//! scripts replies and records sends for the unit tests.

use crate::error::Result;
use std::collections::VecDeque;

/// async 化的冒烟：协议经 async 路径仍走通（CHECK 帧格式 + MockTransport）。
#[cfg(test)]
mod async_smoke {
    use super::*;
    use crate::bootproto::BootProto;

    #[test]
    fn check_over_mock() {
        let mut t = MockTransport::new();
        let mut rep = [0u8; 64];
        rep[0..4].copy_from_slice(&crate::consts::MAGIC);
        rep[4..6].copy_from_slice(&[0x02, 0x02]);
        rep[6..9].copy_from_slice(&[1, 2, 3]);
        t.push_reply(rep);
        let mut p = BootProto::new(t);
        let v = futures_executor::block_on(p.check()).unwrap();
        assert_eq!(v, (1, 2, 3));
    }

    #[test]
    fn timeout_over_mock_maps_to_timeout() {
        let t = MockTransport::new();
        let mut p = BootProto::new(t);
        p.set_timeout(10);
        let r = futures_executor::block_on(p.read_at(0x5000));
        assert!(matches!(r, Err(crate::Error::Timeout)));
    }
}

// generic-only usage (BootProto<T>, no dyn) -- the auto-trait caveat does not apply
#[allow(async_fn_in_trait)]
pub trait Transport {
    /// Send one report payload (zero-padded to 64 bytes upstream).
    async fn send(&mut self, payload: &[u8]) -> Result<()>;
    /// Read one 64-byte report, or `Error::Timeout`.
    async fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]>;
}

pub struct MockTransport {
    replies: VecDeque<[u8; 64]>,
    sent: Vec<Vec<u8>>,
    /// When true, `send` itself errors -- used to test write failures.
    fail_sends: bool,
}

impl MockTransport {
    pub fn new() -> Self {
        Self { replies: VecDeque::new(), sent: Vec::new(), fail_sends: false }
    }

    pub fn push_reply(&mut self, reply: [u8; 64]) {
        self.replies.push_back(reply);
    }

    pub fn fail_sends(&mut self) {
        self.fail_sends = true;
    }

    pub fn sends(&self) -> &[Vec<u8>] {
        &self.sent
    }
}

impl Default for MockTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for MockTransport {
    async fn send(&mut self, payload: &[u8]) -> Result<()> {
        if self.fail_sends {
            return Err(crate::Error::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "mock send failure",
            )));
        }
        self.sent.push(payload.to_vec());
        Ok(())
    }

    async fn recv(&mut self, _timeout_ms: u32) -> Result<[u8; 64]> {
        self.replies.pop_front().ok_or(crate::Error::Timeout)
    }
}
