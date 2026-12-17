// bridge.test.js — generation isolation & timeout semantics of ea9up bridge
// run: node bridge.test.js
const assert = require("assert");

// minimal fake HID device + navigator.hid with inputreport dispatch
function makeFakeHid() {
  const devices = [];
  return {
    hid: {
      devices,
      requestDeviceCalls: 0,
      async getDevices() { return devices; },
      async requestDevice() {
        this.requestDeviceCalls += 1;
        const dev = {
          vendorId: 0x0483,
          productId: 0x575a,
          opened: false,
          async open() { this.opened = true; },
          async close() { this.opened = false; },
          async sendReport(_id, bytes) {
            this.lastSent = Array.from(bytes);
            // the bootloader answers a CHECK frame immediately: emulate it
            const b = bytes;
            if (b[0] === 0x95 && b[1] === 0x27 && b[4] === 0x02 && b[5] === 0x02) {
              const rep = new Uint8Array(64);
              rep[0] = 0x95; rep[1] = 0x27;
              rep[4] = 0x02; rep[5] = 0x02;
              rep[6] = 1; rep[7] = 8; rep[8] = 0;
              setTimeout(() => this._emit(rep), 0);
            }
          },
          addEventListener(_t, fn) { this._listeners.push(fn); },
          _listeners: [],
          _emit(data) {
            for (const fn of this._listeners) fn({ device: this, data });
          },
        };
        devices.push(dev);
        return [dev];
      },
    },
  };
}

const { makeBridge } = require("./bridge.js");

(async () => {
  // 1. connect opens the device
  const fake = makeFakeHid();
  const B = makeBridge(fake.hid);
  const dev = await B.connect(0x0483, 0x575a);
  assert(dev.opened, "device opened on connect");
  assert.strictEqual(fake.hid.requestDeviceCalls, 1, "first connect opens the chooser");

  // 1b. a second connect reuses the authorized device (no chooser popup)
  const devAgain = await B.connect(0x0483, 0x575a);
  assert.strictEqual(devAgain, dev, "second connect reuses the authorized device");
  assert.strictEqual(fake.hid.requestDeviceCalls, 1, "already-authorized connect skips requestDevice");

  // 2. recv times out -> null
  const t0 = await B.recv(dev, 10);
  assert.strictEqual(t0, null, "timeout yields null");

  // 3. inputreport resolves recv
  const p = B.recv(dev, 100);
  dev._emit(new Uint8Array(64).fill(0xAB));
  const got = await p;
  assert(got && got.length === 64 && got[0] === 0xAB, "recv gets report bytes");

  // 4. close cancels pending recv (null) AND drops a stale report arriving after close
  const pending = B.recv(dev, 100);
  await B.close(dev);
  assert.strictEqual(await pending, null, "close resolves pending recv with null");
  dev._emit(new Uint8Array(64).fill(0xEE)); // stale, no pending recv -> dropped

  // 5. reopen + recv gets only fresh reports
  await B.reopen(dev);
  const p2 = B.recv(dev, 100);
  dev._emit(new Uint8Array(64).fill(0x11));
  const got2 = await p2;
  assert(got2 && got2[0] === 0x11, "fresh recv gets fresh report, not the stale one");

  // 6. send pads to 64 bytes
  await B.send(dev, new Uint8Array([1, 2, 3]));
  assert.strictEqual(dev.lastSent.length, 64, "send zero-pads to 64");
  assert.deepStrictEqual(dev.lastSent.slice(0, 3), [1, 2, 3]);

  // 7. reacquire finds the authorized device after a simulated replug
  // (fresh HIDDevice object with the same ids, not opened yet)
  const stale = dev;
  const replugged = { ...dev, opened: false };
  fake.hid.devices.length = 0;
  fake.hid.devices.push(replugged);
  const again = await B.reacquire(0x0483, 0x575a);
  assert.strictEqual(again, replugged, "reacquire returns the authorized device");
  assert(again.opened, "reacquire opens it");
  assert.notStrictEqual(again, stale);

  console.log("bridge tests: all passed");
})().catch((e) => { console.error(e); process.exit(1); });
