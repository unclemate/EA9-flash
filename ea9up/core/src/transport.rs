//! The byte pipe under the protocol: a real HID device, or a mock that
//! scripts replies and records sends for the unit tests.

use crate::error::Result;
use std::collections::VecDeque;

pub trait Transport {
    /// Send one report payload (zero-padded to 64 bytes upstream).
    fn send(&mut self, payload: &[u8]) -> Result<()>;
    /// Read one 64-byte report, or `Error::Timeout`.
    fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]>;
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
    fn send(&mut self, payload: &[u8]) -> Result<()> {
        if self.fail_sends {
            return Err(crate::Error::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "mock send failure",
            )));
        }
        self.sent.push(payload.to_vec());
        Ok(())
    }

    fn recv(&mut self, _timeout_ms: u32) -> Result<[u8; 64]> {
        self.replies.pop_front().ok_or(crate::Error::Timeout)
    }
}
