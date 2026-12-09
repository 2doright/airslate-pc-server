import assert from 'node:assert/strict';
import test from 'node:test';

import { UsbScanTracker } from './usb-scan-tracker.ts';

const DEFAULT_INTERFACE = usbInterface(0xFF, 0x50, 0x01);
const CUSTOM_INTERFACE = usbInterface(0xFF, 0x42, 0x01);

test('shows a newly inserted HDC device', () => {
  const tracker = new UsbScanTracker();

  assert.deepEqual(tracker.observe([]), []);
  const [observed] = tracker.observe([hdcDevice(CUSTOM_INTERFACE)]);

  assert.deepEqual(observed.interfaces, [CUSTOM_INTERFACE]);
});

// Windows DEVPKEY_Device_BusReportedDeviceDesc on the reported HarmonyOS 6
// MatePad is literally '"HDC Device"', including both U+0022 characters.
for (const signature of [DEFAULT_INTERFACE, CUSTOM_INTERFACE]) {
  test(`shows the MatePad's quoted USB product name with subclass ${signature.subclass}`, () => {
    const tracker = new UsbScanTracker();
    tracker.observe([]);

    const devices = tracker.observe([hdcDevice(signature, { product: '"HDC Device"' })]);

    assert.equal(devices.length, 1);
    assert.equal(devices[0].product, '"HDC Device"');
    assert.deepEqual(devices[0].interfaces, [signature]);
    assert.deepEqual(tracker.observe([]), []);
  });
}

test('does not recognize unrelated products containing the HDC name', () => {
  for (const product of [null, 'USB HDC Device', 'HDC Device Pro', '"HDC Device', 'HDC Device"']) {
    const tracker = new UsbScanTracker();
    tracker.observe([]);
    assert.deepEqual(tracker.observe([hdcDevice(DEFAULT_INTERFACE, { product })]), []);
  }
});

test('removes an observed device when it is unplugged', () => {
  const tracker = new UsbScanTracker();

  tracker.observe([]);
  assert.equal(tracker.observe([hdcDevice(DEFAULT_INTERFACE)]).length, 1);
  assert.deepEqual(tracker.observe([]), []);
});

test('ignores devices already present when the scan starts until they are reinserted', () => {
  const tracker = new UsbScanTracker();
  const device = hdcDevice(CUSTOM_INTERFACE);

  assert.deepEqual(tracker.observe([device]), []);
  assert.deepEqual(tracker.observe([]), []);
  assert.equal(tracker.observe([device]).length, 1);
});

function hdcDevice(usbScanInterface, overrides = {}) {
  return {
    vendorId: 0x12D1,
    productId: 0x1101,
    busId: 'bus',
    portChain: [2],
    manufacturer: 'Huawei',
    product: 'HDC Device',
    interfaces: [usbScanInterface],
    ...overrides,
  };
}

function usbInterface(classCode, subclass, protocol) {
  return {
    interfaceNumber: 0,
    classCode,
    subclass,
    protocol,
  };
}
