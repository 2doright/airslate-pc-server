import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Command, Info, Keyboard, Link2, PenTool, Power, Settings, Sparkles, Spline, Touchpad } from 'lucide-react';
import { AboutPage, ROADMAP_URL, hasAvailableUpdate } from './components/about-page';
import { ComingSoonPage } from './components/coming-soon-page';
import { ConnectionPage } from './components/connection-page';
import { PenPage } from './components/pen-page';
import { SettingsPage } from './components/settings-page';
import { Shell, type NavItem } from './components/shell';
import { PresetControls, ShortcutsPage, type RecordingTarget } from './components/shortcuts-page';
import { Button, Card, Spinner } from './components/ui';
import { useAppUpdater, type AppUpdaterState } from './hooks/use-app-updater';
import { useSidebarPreferences } from './lib/sidebar';
import {
  type AppBootstrapDto,
  type SessionStatusEvent,
  type UsbStatusEvent,
  disconnectActiveSession,
  getAppBootstrap,
  getLanIpv4Values,
  openExternal,
  retryUsbConnection,
  setBindingKeys,
  setLaunchAtStartup,
  setRadialOuterSlot,
  setShowLaunchAtStartupOnMainPage,
  setWiredConnectionEnabled,
} from './lib/tauri';

type PageKey = 'connection' | 'pen' | 'shortcuts' | 'touchpad' | 'keyboard' | 'settings' | 'about';

const TABLET_MODE = '数位板';
const TABLET_PAGES: ReadonlySet<PageKey> = new Set(['connection', 'pen', 'shortcuts']);

const PAGE_TITLES: Record<PageKey, string> = {
  connection: '连接',
  pen: '笔与压感',
  touchpad: '触控板',
  keyboard: '键盘',
  shortcuts: '快捷键',
  settings: '设置',
  about: '关于',
};

export function App() {
  const [page, setPage] = useState<PageKey>('connection');
  const [focusUsbInterface, setFocusUsbInterface] = useState(false);
  const [data, setData] = useState<AppBootstrapDto | null>(null);
  const [hasActiveSession, setHasActiveSession] = useState(false);
  const [usbStatus, setUsbStatus] = useState<UsbStatusEvent>({
    state: 'waiting',
    detail: '等待 AirSlate 平板 USB 连接',
    retryable: true,
    device: null,
  });
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshingIpv4, setRefreshingIpv4] = useState(false);
  const [disconnecting, setDisconnecting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [newPresetName, setNewPresetName] = useState('');
  const [recordingTarget, setRecordingTarget] = useState<RecordingTarget | null>(null);
  const usbStatusRevision = useRef(0);
  const updater = useAppUpdater(data?.distribution, data?.updaterSupported ?? false);
  const sidebar = useSidebarPreferences();

  const reportError = useCallback((err: unknown) => {
    setError(err instanceof Error ? err.message : String(err));
  }, []);

  const applySessionStatus = (nextStatus: boolean) => {
    setHasActiveSession(nextStatus);
    setData((current) => current ? {
      ...current,
      sessionStatus: { ...current.sessionStatus, hasActiveSession: nextStatus },
    } : current);
  };

  const load = async (options?: { preserveView?: boolean }) => {
    const preserveView = options?.preserveView ?? false;
    const usbStatusRevisionAtStart = usbStatusRevision.current;
    if (preserveView) {
      setRefreshing(true);
    } else {
      setLoading(true);
      setError(null);
    }
    try {
      const next = await getAppBootstrap();
      setData(next);
      setHasActiveSession(next.sessionStatus.hasActiveSession);
      if (usbStatusRevision.current === usbStatusRevisionAtStart) {
        setUsbStatus(next.usbStatus);
      }
      if (preserveView) setError(null);
    } catch (err) {
      reportError(err);
    } finally {
      if (preserveView) {
        setRefreshing(false);
      } else {
        setLoading(false);
      }
      setBusyKey(null);
    }
  };

  const runAction = async (key: string, action: () => Promise<unknown>) => {
    setBusyKey(key);
    try {
      await action();
      await load({ preserveView: true });
    } catch (err) {
      reportError(err);
      setBusyKey(null);
    }
  };

  const navigate = (next: PageKey) => {
    setRecordingTarget(null);
    setFocusUsbInterface(false);
    setPage(next);
  };

  const handleOpenExternal = (url: string) => {
    void openExternal(url).catch(reportError);
  };

  const handleCopy = (text: string) => navigator.clipboard.writeText(text).then(
    () => true,
    (err: unknown) => {
      reportError(err);
      return false;
    },
  );

  const handleDisconnect = async () => {
    setDisconnecting(true);
    try {
      const status = await disconnectActiveSession();
      applySessionStatus(status.hasActiveSession);
    } catch (err) {
      reportError(err);
    } finally {
      setDisconnecting(false);
    }
  };

  const handleRefreshIpv4 = async () => {
    if (refreshingIpv4) return;
    setRefreshingIpv4(true);
    try {
      const ipv4Values = await getLanIpv4Values();
      setData((current) => (current ? { ...current, ipv4Values } : current));
    } catch (err) {
      reportError(err);
    } finally {
      setRefreshingIpv4(false);
    }
  };

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<SessionStatusEvent>('session-status-changed', (event) => {
      applySessionStatus(event.payload.hasActiveSession);
    })
      .then((removeListener) => (disposed ? removeListener() : (unlisten = removeListener)))
      .catch((err) => { if (!disposed) reportError(err); });
    return () => { disposed = true; unlisten?.(); };
  }, [reportError]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<UsbStatusEvent>('usb-status-changed', (event) => {
      usbStatusRevision.current += 1;
      setUsbStatus(event.payload);
    })
      .then((removeListener) => (disposed ? removeListener() : (unlisten = removeListener)))
      .catch((err) => { if (!disposed) reportError(err); });
    return () => { disposed = true; unlisten?.(); };
  }, [reportError]);

  useEffect(() => {
    void load();
  }, []);

  useEffect(() => {
    if (!recordingTarget) return;
    const pressed = new Set<string>();

    const commit = (keys: string[]) => {
      const target = recordingTarget;
      const normalized = normalizeRecordedKeys(keys);
      if (normalized.length === 0) return;
      setRecordingTarget(null);
      void runAction(target.busyKey, () =>
        target.kind === 'binding' ? setBindingKeys(target.bindingId, normalized) : setRadialOuterSlot(target.index, normalized),
      );
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      const mapped = mapKeyboardEventToKey(event);
      if (mapped) pressed.add(mapped);
    };

    const handleKeyUp = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      const mapped = mapKeyboardEventToKey(event);
      if (!mapped) return;
      pressed.add(mapped);
      commit([...pressed]);
    };

    window.addEventListener('keydown', handleKeyDown, true);
    window.addEventListener('keyup', handleKeyUp, true);
    return () => {
      window.removeEventListener('keydown', handleKeyDown, true);
      window.removeEventListener('keyup', handleKeyUp, true);
    };
  }, [recordingTarget]);

  const navItem = (key: PageKey, icon: ReactNode, tag?: string): NavItem => ({
    key,
    label: PAGE_TITLES[key],
    icon,
    tag,
    active: page === key,
    onClick: () => navigate(key),
  });

  return (
    <Shell
      brandName="AirSlate"
      navGroups={[
        {
          key: 'modes',
          label: '模式',
          items: [
            {
              key: 'tablet',
              label: TABLET_MODE,
              icon: <PenTool />,
              children: [navItem('connection', <Link2 />), navItem('pen', <Spline />), navItem('shortcuts', <Command />)],
            },
            navItem('touchpad', <Touchpad />, '即将推出'),
            navItem('keyboard', <Keyboard />, '即将推出'),
          ],
        },
        { key: 'app', items: [navItem('settings', <Settings />), navItem('about', <Info />)] },
      ]}
      sidebar={sidebar}
      sidebarFooter={(rail) => (
        <SidebarFooter
          collapsed={rail}
          data={data}
          updater={updater}
          hasActiveSession={hasActiveSession}
          disconnecting={disconnecting}
          startupBusy={loading || refreshing || busyKey === 'launch-at-startup'}
          onDisconnect={() => void handleDisconnect()}
          onToggleStartup={(enabled) => void runAction('launch-at-startup', () => setLaunchAtStartup(enabled))}
          onOpenAbout={() => navigate('about')}
        />
      )}
      title={PAGE_TITLES[page]}
      titleParent={TABLET_PAGES.has(page) ? TABLET_MODE : undefined}
      actions={page === 'shortcuts' && data ? (
        <PresetControls
          data={data}
          busyKey={busyKey}
          newPresetName={newPresetName}
          setNewPresetName={setNewPresetName}
          runAction={runAction}
        />
      ) : null}
      onWindowError={reportError}
    >
      {loading ? <LoadingState /> : null}
      {!loading && error && !data ? <ErrorState error={error} onRetry={() => void load()} /> : null}
      {!loading && data ? (
        <>
          {error ? <ErrorState error={error} onRetry={() => void load({ preserveView: true })} /> : null}
          {page === 'connection' ? (
            <ConnectionPage
              data={data}
              usbStatus={usbStatus}
              busyKey={busyKey}
              runAction={runAction}
              refreshingIpv4={refreshingIpv4}
              onRefreshIpv4={() => void handleRefreshIpv4()}
              onRetryUsb={() => void runAction('usb-retry', retryUsbConnection)}
              onSetWiredConnectionEnabled={(enabled) => void runAction('wired-connection', () => setWiredConnectionEnabled(enabled))}
              onOpenUsbSettings={() => {
                navigate('settings');
                setFocusUsbInterface(true);
              }}
              onCopy={handleCopy}
            />
          ) : page === 'pen' ? (
            <PenPage data={data} busyKey={busyKey} runAction={runAction} />
          ) : page === 'touchpad' ? (
            <ComingSoonPage
              icon={<Touchpad />}
              title="触控板模式"
              description="把平板当作电脑的触控板使用。这项功能正在开发中，完成后会在新版本中推出。"
              onOpenRoadmap={() => handleOpenExternal(ROADMAP_URL)}
            />
          ) : page === 'keyboard' ? (
            <ComingSoonPage
              icon={<Keyboard />}
              title="键盘模式"
              description="把平板当作电脑的键盘使用。这项功能正在开发中，完成后会在新版本中推出。"
              onOpenRoadmap={() => handleOpenExternal(ROADMAP_URL)}
            />
          ) : page === 'shortcuts' ? (
            <ShortcutsPage
              data={data}
              busyKey={busyKey}
              runAction={runAction}
              recordingTarget={recordingTarget}
              setRecordingTarget={setRecordingTarget}
            />
          ) : page === 'settings' ? (
            <SettingsPage
              data={data}
              busyKey={busyKey}
              focusUsbInterface={focusUsbInterface}
              sidebarAutoExpand={sidebar.autoExpand}
              onSidebarAutoExpandChange={sidebar.setAutoExpand}
              runAction={runAction}
              setShowLaunchAtStartupOnMainPage={setShowLaunchAtStartupOnMainPage}
            />
          ) : (
            <AboutPage
              data={data}
              busyKey={busyKey}
              updater={updater}
              runAction={runAction}
              onOpenExternal={handleOpenExternal}
            />
          )}
        </>
      ) : null}
    </Shell>
  );
}

function SidebarFooter(props: {
  collapsed: boolean;
  data: AppBootstrapDto | null;
  updater: AppUpdaterState;
  hasActiveSession: boolean;
  disconnecting: boolean;
  startupBusy: boolean;
  onDisconnect: () => void;
  onToggleStartup: (enabled: boolean) => void;
  onOpenAbout: () => void;
}) {
  const { data, updater } = props;
  const sessionTitle = props.hasActiveSession ? '平板已连接' : '等待平板连接';
  const sessionDetail = props.hasActiveSession ? '会话进行中' : '在平板上发起连接';
  const update = hasAvailableUpdate(updater) && updater.info ? updater.info.availableVersion : null;

  return (
    <>
      {update ? (
        <button
          type="button"
          className="sidebar-row sidebar-row--update"
          aria-label={`发现新版本 v${update}，查看更新`}
          title={props.collapsed ? `发现新版本 v${update}` : undefined}
          onClick={props.onOpenAbout}
        >
          <span className="sidebar-row__icon" aria-hidden="true">
            <Sparkles />
            <span className="sidebar-row__badge" />
          </span>
          <span className="sidebar-row__label">新版本 v{update}</span>
          <span className="sidebar-row__pill">更新</span>
        </button>
      ) : null}
      {data?.showLaunchAtStartupOnMainPage ? (
        <button
          type="button"
          role="switch"
          aria-checked={data.launchAtStartup}
          aria-label="开机自启"
          title={props.collapsed ? `开机自启：${data.launchAtStartup ? '已开启' : '已关闭'}` : undefined}
          className="sidebar-row sidebar-row--switch"
          disabled={props.startupBusy}
          onClick={() => props.onToggleStartup(!data.launchAtStartup)}
        >
          <span className="sidebar-row__icon" aria-hidden="true">
            <Power />
            <span className="sidebar-row__badge" />
          </span>
          <span className="sidebar-row__label">开机自启</span>
          <span className="switch switch--sm sidebar-row__switch" aria-hidden="true"><span className="switch__thumb" /></span>
        </button>
      ) : null}
      <div className="sidebar-status" title={props.collapsed ? sessionTitle : undefined}>
        <span className="sidebar-row__icon" aria-hidden="true">
          <span className={props.hasActiveSession ? 'session-dot session-dot--online' : 'session-dot'} />
        </span>
        <span className="sidebar-status__body" role="status" aria-live="polite">
          <span className="sidebar-status__title">{sessionTitle}</span>
          <span className="sidebar-status__detail">{sessionDetail}</span>
        </span>
        {props.hasActiveSession ? (
          <button
            type="button"
            className="sidebar-status__action"
            aria-label="断开现有/残留连接"
            title={props.collapsed ? '平板已连接 · 点击断开连接' : '断开现有/残留连接'}
            onClick={props.onDisconnect}
            disabled={!data || props.disconnecting}
          >
            <span className="sidebar-status__action-label">断开</span>
          </button>
        ) : null}
      </div>
    </>
  );
}

function LoadingState() {
  return (
    <div className="state">
      <Spinner />
      <span>正在读取应用状态</span>
    </div>
  );
}

function ErrorState(props: { error: string; onRetry: () => void }) {
  return (
    <Card className="error-card">
      <div className="error-card__body">
        <strong>无法读取当前状态</strong>
        <p>{props.error}</p>
      </div>
      <Button tone="primary" onClick={props.onRetry}>重试</Button>
    </Card>
  );
}

function normalizeRecordedKeys(keys: string[]) {
  const unique = Array.from(new Set(keys));
  return unique.sort((left, right) => keySortRank(left) - keySortRank(right));
}

function keySortRank(key: string) {
  const rank = new Map([
    ['Ctrl', 0],
    ['左 Ctrl', 1], ['右 Ctrl', 2],
    ['Shift', 3], ['左 Shift', 4], ['右 Shift', 5],
    ['Alt', 6], ['左 Alt', 7], ['右 Alt', 8],
    ['左 Win', 9], ['右 Win', 10],
  ]);
  return rank.get(key) ?? 100 + key.charCodeAt(0);
}

function mapKeyboardEventToKey(event: KeyboardEvent): string | null {
  const namedCodes: Record<string, string> = {
    ControlLeft: '左 Ctrl', ControlRight: '右 Ctrl', ShiftLeft: '左 Shift', ShiftRight: '右 Shift',
    AltLeft: '左 Alt', AltRight: '右 Alt', MetaLeft: '左 Win', MetaRight: '右 Win',
    Space: 'Space', Enter: 'Enter', NumpadEnter: 'Num Enter', Tab: 'Tab', Escape: 'Esc',
    Backspace: 'Backspace', Delete: 'Delete', Insert: 'Insert', Home: 'Home', End: 'End',
    PageUp: 'Page Up', PageDown: 'Page Down', ArrowUp: '↑', ArrowDown: '↓',
    ArrowLeft: '←', ArrowRight: '→', CapsLock: 'Caps Lock', NumLock: 'Num Lock',
    ScrollLock: 'Scroll Lock', PrintScreen: 'Print Screen', Pause: 'Pause', ContextMenu: '菜单键',
    Backquote: '`', Minus: '-', Equal: '=', BracketLeft: '[', BracketRight: ']',
    Backslash: '\\', Semicolon: ';', Quote: "'", Comma: ',', Period: '.', Slash: '/',
    NumpadAdd: 'Num +', NumpadSubtract: 'Num -', NumpadMultiply: 'Num *',
    NumpadDivide: 'Num /', NumpadDecimal: 'Num .',
    AudioVolumeMute: '静音', AudioVolumeDown: '音量 -', AudioVolumeUp: '音量 +',
    MediaTrackPrevious: '上一曲', MediaTrackNext: '下一曲', MediaPlayPause: '播放/暂停',
    MediaStop: '停止', BrowserBack: '浏览器后退', BrowserForward: '浏览器前进',
    BrowserRefresh: '浏览器刷新', BrowserStop: '浏览器停止', BrowserSearch: '浏览器搜索',
    BrowserFavorites: '浏览器收藏', BrowserHome: '浏览器主页',
  };
  const named = namedCodes[event.code];
  if (named) return named;

  const letter = event.code.match(/^Key([A-Z])$/);
  if (letter) return letter[1];
  const digit = event.code.match(/^Digit([0-9])$/);
  if (digit) return digit[1];
  const numpad = event.code.match(/^Numpad([0-9])$/);
  if (numpad) return `Num ${numpad[1]}`;
  const functionKey = event.code.match(/^F([1-9]|1[0-9]|2[0-4])$/);
  if (functionKey) return `F${functionKey[1]}`;
  return null;
}
