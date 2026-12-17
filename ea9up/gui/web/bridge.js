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
  // reports that arrived before any recv was registered (the send/recv
  // await gap lets the reply event slip in first).  Every report is
  // tagged with the session generation; close() bumps the generation, so
  // a fresh handle never sees the previous session's bytes (the web
  // equivalent of the desktop's empty-buffer reopen).
  const queued = new Map(); // device -> [Uint8Array]
  const listening = new Set();
  let taps = 0; // first reports are logged raw to diagnose the wire format

  // inputreport fires on the HIDDevice object, NOT on navigator.hid --
  // attach per device at every open point (attach is idempotent)
  function attach(dev) {
    if (listening.has(dev)) return;
    listening.add(dev);
    dev.addEventListener("inputreport", (ev) => {
      if (taps < 12) {
        taps += 1;
        const b = new Uint8Array(ev.data.buffer, ev.data.byteOffset, Math.min(ev.data.byteLength, 8));
        console.info("[ea9up bridge] inputreport: reportId", ev.reportId,
          "len", ev.data.byteLength, "head", Array.from(b).map((x) => x.toString(16)).join(" "));
      }
      // no session on this handle (closed, mid-close/reopen, or replugged):
      // the bytes belong to a stale session -- drop them
      if (!ev.device.opened) return;
      if (ev.data.byteLength !== 64) return; // non-protocol collection frame
      const u8 = new Uint8Array(ev.data.buffer, ev.data.byteOffset, ev.data.byteLength);
      for (const entry of [...pending]) {
        if (entry.dev !== ev.device) continue;
        pending.delete(entry);
        clearTimeout(entry.timer);
        entry.resolve(u8);
        return; // one report resolves exactly one recv
    }
      // no waiting recv: buffer for the next one (the reply to the send
      // we just awaited)
      const q = queued.get(ev.device) || [];
      if (q.length < 8) q.push(u8);
      queued.set(ev.device, q);
    });
  }

  return {
    async probe(devs) {
      // one physical device can expose several HID collections; only the
      // bootloader one answers the CHECK frame -- probe them (desktop has
      // the same race, resolved by enumeration order; here we probe)
      const CHECK = [0x95, 0x27, 0x68, 0x18, 0x02, 0x02]; // boot MAGIC + CMD_CHECK
      console.info("[ea9up bridge] probing", devs.length, "collection(s)");
      for (const dev of devs) {
        // the descriptor's own output/input report id (0 = unnumbered)
        const outs = (dev.collections || []).flatMap((c) => c.outputReports || []);
        const rid = outs.find((r) => r.reportId > 0)?.reportId ?? 0;
        if (!dev.opened) await dev.open();
        attach(dev);
        const padded = new Uint8Array(64);
        padded.set(CHECK);
        try {
          await dev.sendReport(rid, padded);
          console.info("[ea9up bridge] sent CHECK (reportId", rid, ") to", dev.productName || "device");
        } catch (e) {
          console.warn("[ea9up bridge] sendReport failed:", e && e.message || e);
          await dev.close();
          continue; // collection may not accept output reports
        }
        const rep = await this.recv(dev, 1000);
        if (rep && rep[0] === 0x95 && rep[1] === 0x27 && rep[4] === 0x02) {
          console.info("[ea9up bridge] probe answered -- device ready");
          return dev;
        }
        console.warn("[ea9up bridge] probe got no CHECK reply from this collection");
        await dev.close();
      }
      return null;
    },

    async connect(vid, pid) {
      // A previously authorized device is already visible via getDevices():
      // reuse it without triggering the browser's native chooser dialog.
      // The chooser only appears on first pairing (or after permission is
      // revoked), and that native permission UI cannot be styled by the page.
      const granted = (await hid.getDevices()).filter(
        (d) => d.vendorId === vid && d.productId === pid
      );
      if (granted.length > 0) {
        console.info("[ea9up bridge] trying", granted.length, "already-authorized device(s)");
        const dev = await this.probe(granted);
        if (dev) return dev;
      }
      const devs = await hid.requestDevice({
        filters: [{ vendorId: vid, productId: pid }],
      });
      return await this.probe(devs);
    },

    async send(dev, bytes) {
      const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const padded = new Uint8Array(64);
      padded.set(u8.subarray(0, 64));
      // WebHID sendReport has no timeout: a wedged device that stops
      // draining OUT reports leaves the promise pending forever (UI hang).
      // Cap it so the protocol fails with a visible error instead.
      let timer;
      try {
        await Promise.race([
          dev.sendReport(0, padded).finally(() => clearTimeout(timer)),
          new Promise((_, reject) => {
            timer = setTimeout(() => reject(new Error("sendReport timeout")), 5000);
          }),
        ]);
      } finally {
        clearTimeout(timer);
      }
    },

    recv(dev, timeoutMs) {
      const q = queued.get(dev) || [];
      if (q.length > 0) {
        return Promise.resolve(q.shift());
      }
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
      queued.delete(dev); // fresh handle: nothing from the old session
      await dev.close();
    },

    async reopen(dev) {
      await dev.open();
      attach(dev);
    },

    // web substitute for "the recovery bundle is on disk": a browser
    // download; the UI gates the flash on the user confirming the save
    download(name, bytes) {
      const blob = new Blob([bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes)]);
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = name;
      document.body.appendChild(a);
      a.click();
      a.remove();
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
      attach(dev);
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
