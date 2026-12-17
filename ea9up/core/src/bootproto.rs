//! The bootloader's three-command protocol (CHECK / START / READ) plus the
//! linear DATA stream.  Mirrors tools/ea9flash.py; the stream's chunking and
//! tail are the bootloader's contract, not a choice -- do not "clean them
//! up" without re-running the hardware smoke test.

use crate::consts::MAGIC;
use crate::error::{Error, Result};
use crate::transport::Transport;

const CMD_START: [u8; 2] = [0x01, 0x01];
const CMD_CHECK: [u8; 2] = [0x02, 0x02];
const CMD_READ: [u8; 2] = [0x03, 0x03];
const CHUNK: usize = 64;

pub struct BootProto<T: Transport> {
    t: T,
    timeout_ms: u32,
    progress: Option<Box<dyn FnMut(f32)>>,
}

impl<T: Transport> BootProto<T> {
    pub fn new(t: T) -> Self {
        Self { t, timeout_ms: 5000, progress: None }
    }

    /// Receives 0.0..=1.0 while the DATA stream runs (the GUI's progress bar).
    pub fn set_progress(&mut self, f: Option<Box<dyn FnMut(f32)>>) {
        self.progress = f;
    }

    pub fn set_timeout(&mut self, timeout_ms: u32) {
        self.timeout_ms = timeout_ms;
    }

    pub fn into_inner(self) -> T {
        self.t
    }

    /// CHECK: the device's firmware version triplet.
    pub async fn check(&mut self) -> Result<(u8, u8, u8)> {
        let mut cmd = [0u8; 6];
        cmd[..4].copy_from_slice(&MAGIC);
        cmd[4..6].copy_from_slice(&CMD_CHECK);
        self.t.send(&cmd).await?;
        let rep = self.frame_reply(&CMD_CHECK).await?;
        Ok((rep[6], rep[7], rep[8]))
    }

    /// START: arm the bootloader for a sequential app write.
    pub async fn start(&mut self, version: (u8, u8, u8)) -> Result<()> {
        let mut cmd = [0u8; 9];
        cmd[..4].copy_from_slice(&MAGIC);
        cmd[4..6].copy_from_slice(&CMD_START);
        cmd[6..9].copy_from_slice(&[version.0, version.1, version.2]);
        self.t.send(&cmd).await?;
        self.frame_reply(&CMD_START).await?;
        Ok(())
    }

    /// READ ('spy'): raw flash bytes at addr -- 64 bytes with no frame.
    pub async fn read_at(&mut self, addr: u32) -> Result<[u8; 64]> {
        let mut cmd = [0u8; 10];
        cmd[..4].copy_from_slice(&MAGIC);
        cmd[4..6].copy_from_slice(&CMD_READ);
        cmd[6..10].copy_from_slice(&addr.to_le_bytes());
        self.t.send(&cmd).await?;
        self.t.recv(self.timeout_ms).await.map_err(|e| match e {
            Error::Timeout => Error::Timeout,
            other => other,
        })
    }

    /// READ pages until `len` bytes are collected.  Progress callback
    /// (same channel as `stream`) reports the read fraction 0..1, so the
    /// post-replug verify pass shows movement instead of hanging.
    pub async fn dump(&mut self, base: u32, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        let pages = len / CHUNK + 1;
        for (i, off) in (0..len).step_by(CHUNK).enumerate() {
            out.extend_from_slice(&self.read_at(base + off as u32).await?);
            if let Some(f) = self.progress.as_mut() {
                f(((i + 1) as f32 / pages as f32).min(1.0));
            }
        }
        out.truncate(len);
        Ok(out)
    }

    /// The linear, address-less DATA stream.  The bootloader writes chunks
    /// sequentially from APP_BASE; the tail is zero-filled chunks through
    /// `limit = (len/1024)*1024 + 1024` inclusive (ea9flash's `pos <= limit`
    /// loop) and every chunk must be acked.
    pub async fn stream(&mut self, image: &[u8]) -> Result<()> {
        let limit = (image.len() / 1024) * 1024 + 1024;
        let mut pos = 0usize;
        while pos <= limit {
            // Python slices truncate past the end; Rust's `get` would return
            // None for a range ending beyond len -- clamp like the reference.
            let end = (pos + CHUNK).min(image.len());
            let chunk = image.get(pos..end).unwrap_or(&[]);
            self.t.send(chunk).await?;
            self.t.recv(self.timeout_ms).await.map_err(|_| Error::Timeout)?;
            pos += CHUNK;
            if let Some(f) = self.progress.as_mut() {
                f(pos as f32 / (limit + CHUNK) as f32);
            }
        }
        Ok(())
    }

    async fn frame_reply(&mut self, cmd: &[u8; 2]) -> Result<[u8; 64]> {
        let rep = self.t.recv(self.timeout_ms).await?;
        if rep[0..4] != MAGIC {
            return Err(Error::Protocol(format!(
                "bad magic in reply: {}",
                hex(&rep[0..8])
            )));
        }
        if rep[4..6] != *cmd {
            return Err(Error::Protocol(format!(
                "reply for {}, expected {}",
                hex(&rep[4..6]),
                hex(cmd)
            )));
        }
        Ok(rep)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}
