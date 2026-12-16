// bridge.js — WebHID helpers for ea9up wasm. Loaded as a plain script;
// exposes window.ea9upBridge (browser) and makeBridge(hid) (tests).
//
// Handle discipline (the device desyncs if a handle that has done READs is
// reused for START+stream): the Rust side calls close() then reopen() for a
// fresh handle; close() cancels every pending recv with null and drops all
// in-flight inputreports, so nothing from the old session can be delivered
// after the reopen (the web equivalent of the desktop's discard-and-reopen).
function makeBridge(hid) {
  const pending = new Set();

  hid.addEventListener("inputreport", (ev) => {
    for (const entry of [...pending]) {
      if (entry.dev !== ev.device) continue;
      // only 64-byte reports are protocol replies; the device may also emit
      // other-collection frames (diagnostics) that must be ignored here
      if (ev.data.byteLength !== 64) continue;
      const u8 = new Uint8Array(ev.data.buffer, ev.data.byteOffset, ev.data.byteLength);
      pending.delete(entry);
      clearTimeout(entry.timer);
      entry.resolve(u8);
      return; // one report resolves exactly one recv
    }
    // no matching pending recv: drop (stale session or unsolicited)
  });

  return {
    async connect(vid, pid) {
      const devs = await hid.requestDevice({
        filters: [{ vendorId: vid, productId: pid }],
      });
      const dev = devs.find((d) => d.open !== undefined) || devs[0];
      if (!dev) return null;
      if (!dev.opened) await dev.open();
      return dev;
    },

    async send(dev, bytes) {
      const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const padded = new Uint8Array(64);
      padded.set(u8.subarray(0, 64));
      await dev.sendReport(0, padded);
    },

    recv(dev, timeoutMs) {
      return new Promise((resolve) => {
        const entry = { dev, resolve, timer: null };
        entry.timer = setTimeout(() => {
          pending.delete(entry);
          resolve(null);
        }, timeoutMs);
        pending.add(entry);
      });
    },

    async close(dev) {
      for (const entry of [...pending]) {
        if (entry.dev !== dev) continue;
        pending.delete(entry);
        clearTimeout(entry.timer);
        entry.resolve(null);
      }
      await dev.close();
    },

    async reopen(dev) {
      await dev.open();
    },

    // after a physical replug the cached HIDDevice object is stale; pick the
    // (already authorized) device back up from getDevices -- no prompt
    async reacquire(vid, pid) {
      const devs = await hid.getDevices();
      const dev = devs.find(
        (d) => d.vendorId === vid && d.productId === pid
      );
      if (!dev) return null;
      if (!dev.opened) await dev.open();
      return dev;
    },
  };
}

if (typeof navigator !== "undefined" && navigator.hid) {
  window.ea9upBridge = makeBridge(navigator.hid);
}
if (typeof module !== "undefined") {
  module.exports = { makeBridge };
}
