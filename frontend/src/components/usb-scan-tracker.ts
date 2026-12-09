import type { UsbScanDevice } from '../lib/tauri';

export class UsbScanTracker {
  private baselineKeys: Set<string> | null = null;

  observe(snapshot: UsbScanDevice[]) {
    const hdcDevices = snapshot.filter(isHdcDevice);
    const currentKeys = new Set(hdcDevices.map(usbPhysicalKey));

    if (this.baselineKeys === null) {
      this.baselineKeys = currentKeys;
      return [];
    }

    for (const key of this.baselineKeys) {
      if (!currentKeys.has(key)) this.baselineKeys.delete(key);
    }

    return hdcDevices.filter((device) => !this.baselineKeys!.has(usbPhysicalKey(device)));
  }
}

function isHdcDevice(device: UsbScanDevice) {
  const product = device.product?.trim().toLowerCase();
  // Some Harmony devices include literal quotes in the USB product string.
  return product === 'hdc device' || product === '"hdc device"';
}

export function usbPhysicalKey(device: UsbScanDevice) {
  return `${device.busId}\u0000${device.portChain.join('.')}`;
}
