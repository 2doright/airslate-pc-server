import { useEffect, useRef, useState } from 'react';
import { ScanLine } from 'lucide-react';
import { IS_MACOS } from '../lib/platform';
import { setLaunchAtStartup, setUsbInterface, setWiredConnectionEnabled, type AppBootstrapDto } from '../lib/tauri';
import { Button, Card, Row, Section, Switch, TextInput } from './ui';
import { UsbScanDialog } from './usb-scan-dialog';

const DEFAULT_USB_INTERFACE = 'FF/50/01';

export function SettingsPage(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  focusUsbInterface: boolean;
  sidebarAutoExpand: boolean;
  onSidebarAutoExpandChange: (enabled: boolean) => void;
  runAction: (key: string, action: () => Promise<unknown>) => Promise<void>;
}) {
  const [usbInterface, setUsbInterfaceValue] = useState(() => displayUsbInterfaceInput(props.data.usbInterface));
  const [usbScannerOpen, setUsbScannerOpen] = useState(false);
  const [wiredDisabledForScan, setWiredDisabledForScan] = useState(false);
  const usbInputRef = useRef<HTMLInputElement>(null);
  const mountedRef = useRef(true);
  const openingUsbScannerRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => setUsbInterfaceValue(displayUsbInterfaceInput(props.data.usbInterface)), [props.data.usbInterface]);

  useEffect(() => {
    if (!props.focusUsbInterface) return;
    usbInputRef.current?.scrollIntoView({ block: 'center' });
    usbInputRef.current?.focus();
  }, [props.focusUsbInterface]);

  const saveUsbInterface = () => {
    const normalized = formatUsbInterfaceInput(usbInterface);
    if (!isCompleteUsbInterface(normalized)) {
      setUsbInterfaceValue('');
      if (props.data.usbInterface !== DEFAULT_USB_INTERFACE) {
        void props.runAction('usb-interface', () => setUsbInterface(''));
      }
      return;
    }

    const nextInterface = normalized === DEFAULT_USB_INTERFACE ? '' : normalized;
    setUsbInterfaceValue(nextInterface);
    if (normalized === props.data.usbInterface) return;
    void props.runAction('usb-interface', () => setUsbInterface(normalized));
  };

  const openUsbScanner = async () => {
    if (openingUsbScannerRef.current || props.busyKey === 'wired-connection') return;
    openingUsbScannerRef.current = true;
    try {
      let wiredAutoDisabled = false;
      if (props.data.wiredConnectionEnabled) {
        let disabled = false;
        await props.runAction('wired-connection', async () => {
          await setWiredConnectionEnabled(false);
          disabled = true;
        });
        if (!disabled || !mountedRef.current) return;
        wiredAutoDisabled = true;
      }
      if (!mountedRef.current) return;
      setWiredDisabledForScan(wiredAutoDisabled);
      setUsbScannerOpen(true);
    } finally {
      openingUsbScannerRef.current = false;
    }
  };

  return (
    <div className="page">
      <Section title="启动">
        <Card className="list">
          <Row
            title="开机自启"
            description="登录系统后自动在后台运行，随时等待连接。"
            control={(
              <Switch
                ariaLabel="开机自启"
                checked={props.data.launchAtStartup}
                disabled={props.busyKey === 'launch-at-startup'}
                onChange={(enabled) => void props.runAction('launch-at-startup', () => setLaunchAtStartup(enabled))}
              />
            )}
          />
        </Card>
      </Section>

      <Section title="侧边栏">
        <Card className="list">
          <Row
            title="悬停自动展开"
            description={`侧边栏未固定时，鼠标移入即展开，移出后自动收起。点击侧边栏顶部按钮或按 ${IS_MACOS ? '⌘B' : 'Ctrl+B'} 可固定侧边栏。`}
            control={(
              <Switch
                ariaLabel="悬停自动展开侧边栏"
                checked={props.sidebarAutoExpand}
                onChange={props.onSidebarAutoExpandChange}
              />
            )}
          />
        </Card>
      </Section>

      <Section title="有线连接">
        <Card className="list">
          <Row
            htmlFor="usb-interface"
            title="USB 设备接口"
            description={`默认接口：${DEFAULT_USB_INTERFACE}；自定义时输入 6 位十六进制值，斜杠自动插入。连接遇到问题时，可扫描设备获取当前鸿蒙设备的接口值。`}
            control={(
              <div className="inline-controls">
                <TextInput
                  ref={usbInputRef}
                  id="usb-interface"
                  className="input--mono input--interface"
                  value={usbInterface}
                  disabled={props.busyKey === 'usb-interface'}
                  placeholder={DEFAULT_USB_INTERFACE}
                  maxLength={8}
                  inputMode="text"
                  autoComplete="off"
                  spellCheck={false}
                  pattern="[0-9A-Fa-f]{2}/[0-9A-Fa-f]{2}/[0-9A-Fa-f]{2}"
                  onChange={(event) => setUsbInterfaceValue(formatUsbInterfaceInput(event.target.value))}
                  onBlur={saveUsbInterface}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter') event.currentTarget.blur();
                  }}
                />
                <Button
                  disabled={props.busyKey === 'wired-connection'}
                  onClick={() => void openUsbScanner()}
                >
                  <ScanLine aria-hidden="true" />
                  扫描设备
                </Button>
              </div>
            )}
          />
        </Card>
      </Section>

      {usbScannerOpen ? (
        <UsbScanDialog
          wiredAutoDisabled={wiredDisabledForScan}
          onClose={() => {
            setUsbScannerOpen(false);
            setWiredDisabledForScan(false);
          }}
        />
      ) : null}
    </div>
  );
}

function formatUsbInterfaceInput(value: string) {
  if (/[^0-9a-f/]/i.test(value)) return '';
  const hex = value.replace(/\//g, '').toUpperCase();
  if (hex.length > 6) return '';
  return [hex.slice(0, 2), hex.slice(2, 4), hex.slice(4, 6)].filter(Boolean).join('/');
}

function displayUsbInterfaceInput(value: string) {
  return value === DEFAULT_USB_INTERFACE ? '' : formatUsbInterfaceInput(value);
}

function isCompleteUsbInterface(value: string) {
  return /^[0-9A-F]{2}\/[0-9A-F]{2}\/[0-9A-F]{2}$/.test(value);
}
