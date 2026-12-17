import { useEffect, useRef, useState } from 'react';
import { Check, CircleHelp, Copy, Monitor, Network, RefreshCw, TriangleAlert, Usb } from 'lucide-react';
import type { AppBootstrapDto, UsbStatusEvent, WirelessStatusEvent } from '../lib/tauri';
import { setSelectedMonitor } from '../lib/tauri';
import { cn } from '../lib/cn';
import { Badge, Button, Card, IconButton, Section, StatusDot, Switch, onRadioGroupKeyDown, useDismiss } from './ui';

const LINUX_UDEV_SETUP = `sudo tee /etc/udev/rules.d/70-airslate.rules > /dev/null <<'EOF'
KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"
SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="12d1", ENV{ID_MM_DEVICE_IGNORE}="1", TAG+="uaccess"
SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="18d1", ENV{ID_MM_DEVICE_IGNORE}="1", TAG+="uaccess"
EOF
sudo modprobe uinput
sudo udevadm control --reload-rules
sudo udevadm trigger --action=add --subsystem-match=misc --sysname-match=uinput
sudo udevadm settle`;

export function ConnectionPage(props: {
  data: AppBootstrapDto;
  usbStatus: UsbStatusEvent;
  wirelessStatus: WirelessStatusEvent;
  busyKey: string | null;
  runAction: (key: string, action: () => Promise<unknown>) => Promise<void>;
  refreshingIpv4: boolean;
  onRefreshIpv4: () => void;
  onRetryUsb: () => void;
  onSetWiredConnectionEnabled: (enabled: boolean) => void;
  onOpenUsbSettings: () => void;
  onCopy: (text: string) => Promise<boolean>;
}) {
  return (
    <div className="page">
      {props.data.distribution === 'appImage' ? <AppImageSetupCard onCopy={props.onCopy} /> : null}

      <div className="connection-grid">
        <NetworkCard
          addresses={props.data.ipv4Values}
          status={props.wirelessStatus}
          refreshing={props.refreshingIpv4}
          onRefresh={props.onRefreshIpv4}
          onCopy={props.onCopy}
        />
        <WiredCard
          status={props.usbStatus}
          enabled={props.data.wiredConnectionEnabled}
          busy={props.busyKey === 'usb-retry' || props.busyKey === 'wired-connection'}
          onRetry={props.onRetryUsb}
          onSetEnabled={props.onSetWiredConnectionEnabled}
          onOpenUsbSettings={props.onOpenUsbSettings}
        />
      </div>

      <Section title="显示器" description="笔输入将映射到所选显示器。">
        {props.data.monitors.length > 0 ? (
          <Card className="list">
            <div role="radiogroup" aria-label="选择显示器" aria-disabled={props.busyKey === 'monitor'} onKeyDown={onRadioGroupKeyDown}>
              {props.data.monitors.map((monitor, index) => (
                <button
                  key={monitor.id}
                  type="button"
                  role="radio"
                  aria-checked={monitor.selected}
                  tabIndex={monitor.selected || (index === 0 && !props.data.monitors.some((item) => item.selected)) ? 0 : -1}
                  className={cn('choice', monitor.selected && 'choice--selected')}
                  onClick={() => {
                    if (!monitor.selected && props.busyKey !== 'monitor') void props.runAction('monitor', () => setSelectedMonitor(monitor.id));
                  }}
                >
                  <span className="choice__icon" aria-hidden="true"><Monitor /></span>
                  <span className="choice__body">
                    <span className="choice__title">
                      {monitor.label}
                      {monitor.isPrimary ? <Badge>主屏幕</Badge> : null}
                    </span>
                    <span className="choice__meta">{monitor.pixelWidth} × {monitor.pixelHeight}</span>
                  </span>
                  <span className="choice__radio" aria-hidden="true">{monitor.selected ? <Check /> : null}</span>
                </button>
              ))}
            </div>
          </Card>
        ) : (
          <Card className="empty">未发现显示器</Card>
        )}
      </Section>
    </div>
  );
}

function NetworkCard(props: {
  addresses: string[];
  status: WirelessStatusEvent;
  refreshing: boolean;
  onRefresh: () => void;
  onCopy: (text: string) => Promise<boolean>;
}) {
  const [primary, ...others] = props.addresses;
  const [copiedAddress, setCopiedAddress] = useState<string | null>(null);
  const ready = props.status.state === 'ready';
  const copied = primary !== undefined && copiedAddress === primary;

  useEffect(() => {
    if (copiedAddress === null) return;
    const timer = window.setTimeout(() => setCopiedAddress(null), 1_400);
    return () => window.clearTimeout(timer);
  }, [copiedAddress]);

  return (
    <Card className="tile">
      <header className="tile__header">
        <span className="tile__label"><Network aria-hidden="true" />局域网连接</span>
        <div className="tile__actions">
          {ready && primary ? (
            <IconButton label={copied ? '已复制' : '复制地址'} onClick={() => void props.onCopy(primary).then((ok) => setCopiedAddress(ok ? primary : null))}>
              {copied ? <Check /> : <Copy />}
            </IconButton>
          ) : null}
          <IconButton label="刷新局域网地址" onClick={props.onRefresh} disabled={props.refreshing}>
            <RefreshCw className={props.refreshing ? 'spin' : undefined} />
          </IconButton>
        </div>
      </header>
      {!ready ? (
        <div className="tile__status" role="status" aria-live="polite">
          <div className="tile__value">
            <StatusDot tone="danger" />
            局域网服务异常
          </div>
          <p className="tile__detail" title={props.status.detail}>{props.status.detail}</p>
        </div>
      ) : primary ? (
        <>
          <div className="tile__value tile__value--address">{primary}</div>
          <p className="tile__detail">在设备的 AirSlate 中输入此地址并连接</p>
          {others.length > 0 ? (
            <div className="tile__footer">
              <div className="address-list" aria-label="其他局域网地址">
                {others.map((value) => <span key={value} className="address-chip">{value}</span>)}
              </div>
            </div>
          ) : null}
        </>
      ) : (
        <>
          <div className="tile__value">未发现局域网地址</div>
          <p className="tile__detail">检查网络连接后刷新。</p>
        </>
      )}
    </Card>
  );
}

function WiredCard(props: {
  status: UsbStatusEvent;
  enabled: boolean;
  busy: boolean;
  onRetry: () => void;
  onSetEnabled: (enabled: boolean) => void;
  onOpenUsbSettings: () => void;
}) {
  const state = props.status.state;
  const copy = props.enabled ? usbStatusCopy(props.status) : { title: '有线模式已关闭', detail: '现在可按常规方式连接设备与电脑并使用' };
  const tone = !props.enabled ? 'neutral' : state === 'connected' ? 'success' : state === 'error' ? 'danger' : 'accent';
  const pending = props.enabled && (state === 'waiting_accessory' || state === 'authorizing' || state === 'handshaking');

  return (
    <Card className="tile">
      <header className="tile__header">
        <span className="tile__label"><Usb aria-hidden="true" />有线连接</span>
        <div className="tile__actions">
          {props.enabled ? (
            <IconButton label="重新连接" onClick={props.onRetry} disabled={props.busy || !props.status.retryable}>
              <RefreshCw className={props.busy ? 'spin' : undefined} />
            </IconButton>
          ) : null}
          <UsbHelp onOpenUsbSettings={props.onOpenUsbSettings} />
          <span title={props.enabled && state === 'connected' ? '有线连接使用中，断开后才能关闭有线模式' : undefined}>
            <Switch
              checked={props.enabled}
              disabled={props.busy || (props.enabled && state === 'connected')}
              ariaLabel="启用或关闭有线连接"
              onChange={props.onSetEnabled}
            />
          </span>
        </div>
      </header>
      <div className="tile__status" role="status" aria-live="polite">
        <div className="tile__value">
          <StatusDot tone={tone} pulse={pending} />
          {copy.title}
        </div>
        <p className="tile__detail" title={props.enabled ? props.status.detail : undefined}>{copy.detail}</p>
      </div>
    </Card>
  );
}

function UsbHelp(props: { onOpenUsbSettings: () => void }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useDismiss(ref, open, () => setOpen(false));

  return (
    <div className="popover-anchor" ref={ref}>
      <IconButton label="连接遇到问题？" active={open} aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        <CircleHelp />
      </IconButton>
      {open ? (
        <div className="popover popover--end" role="dialog" aria-label="有线连接帮助">
          <strong>连接遇到问题？</strong>
          <p>获取并填写当前鸿蒙设备的 USB 设备接口值后重新连接。</p>
          <Button
            size="sm"
            onClick={() => {
              setOpen(false);
              props.onOpenUsbSettings();
            }}
          >
            打开 USB 设备接口设置
          </Button>
        </div>
      ) : null}
    </div>
  );
}

function AppImageSetupCard(props: { onCopy: (text: string) => Promise<boolean> }) {
  return (
    <Card className="callout">
      <div className="callout__icon"><TriangleAlert aria-hidden="true" /></div>
      <div className="callout__body">
        <strong>完成 Linux 权限设置</strong>
        <p>直接运行 AppImage 的用户需要一次性安装同一份 udev 规则，完成后重新连接设备即可。</p>
        <div className="code-block">
          <pre><code>{LINUX_UDEV_SETUP}</code></pre>
          <IconButton label="复制命令" className="code-block__copy" onClick={() => void props.onCopy(LINUX_UDEV_SETUP)}>
            <Copy />
          </IconButton>
        </div>
      </div>
    </Card>
  );
}

function usbStatusCopy(status: UsbStatusEvent) {
  switch (status.state) {
    case 'waiting_accessory':
      return { title: '等待授权', detail: '请在设备的 AirSlate 页面发起连接并授权' };
    case 'authorizing':
      return { title: '等待授权', detail: '请在设备上允许 AirSlate 访问 USB' };
    case 'handshaking':
      return { title: '正在连接', detail: '正在建立有线会话' };
    case 'connected':
      return { title: '已连接', detail: '有线连接已就绪，可以使用' };
    case 'error':
      return { title: '连接失败', detail: '请重新插拔 USB 数据线后重试' };
    default:
      return { title: '未连接', detail: '连接设备后会自动开始' };
  }
}
