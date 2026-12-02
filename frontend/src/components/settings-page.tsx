import { useEffect, useState, type ReactNode } from 'react';
import { AppWindow, Cable, CircleHelp, Crosshair, Eye, ExternalLink, FlaskConical, Gauge, Map, MessagesSquare, MousePointer, Power, ScanLine, Star } from 'lucide-react';
import foregroundIcon from '../assets/foreground.png';
import { Switch, TextInput } from './ui';
import { UsbScanDialog } from './usb-scan-dialog';
import { setHoverMovePolicy, setLaunchAtStartup, setLatestContactMoveOnly, setLatestContactMoveToleranceMs, setPointerOutput, setPreciseAnchorCorrectionEnabled, setPreemptPreviousStroke, setUpdateChannel, setUsbInterface, type AppBootstrapDto, type HoverMovePolicyLevel } from '../lib/tauri';
import type { AppUpdaterState } from '../hooks/use-app-updater';

type SettingsTab = 'general' | 'advanced' | 'about';

const HOVER_MOVE_POLICIES: ReadonlyArray<{
  level: HoverMovePolicyLevel;
  label: string;
  description: string;
}> = [
  { level: 0, label: '完整轨迹', description: '不跳过任何 hover 点，保留原始轨迹（默认）。' },
  { level: 1, label: '轻度降采样', description: '相邻点间隔不足 4 ms 时合并，保留大部分轨迹细节。' },
  { level: 2, label: '中度降采样', description: '相邻点间隔不足 8 ms 时合并，降低积压并保留主要轨迹。' },
  { level: 3, label: '最新点', description: '积压时只保留最新轨迹点，延迟最低但会跳过更多点。' },
];

export function SettingsPage(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  onOpenGithub: () => void;
  onOpenReleases: () => void;
  onOpenIssues: () => void;
  onOpenDiscussions: () => void;
  onOpenRoadmap: () => void;
  onOpenExternal: (url: string) => void;
  initialTab?: SettingsTab;
  updater: AppUpdaterState;
  runAction: (key: string, action: () => Promise<unknown>) => Promise<void>;
  setShowLaunchAtStartupOnMainPage: (enabled: boolean) => Promise<unknown>;
}) {
  const [tab, setTab] = useState<SettingsTab>(props.initialTab ?? 'general');
  const [moveToleranceMs, setMoveToleranceMs] = useState(props.data.latestContactMoveToleranceMs);
  const [hoverMovePolicy, setHoverMovePolicyLevel] = useState<HoverMovePolicyLevel>(props.data.hoverMovePolicy);
  const [usbInterface, setUsbInterfaceValue] = useState(() => displayUsbInterfaceInput(props.data.usbInterface));
  const [usbScannerOpen, setUsbScannerOpen] = useState(false);

  useEffect(() => setMoveToleranceMs(props.data.latestContactMoveToleranceMs), [props.data.latestContactMoveToleranceMs]);
  useEffect(() => setHoverMovePolicyLevel(props.data.hoverMovePolicy), [props.data.hoverMovePolicy]);
  useEffect(() => setUsbInterfaceValue(displayUsbInterfaceInput(props.data.usbInterface)), [props.data.usbInterface]);

  const saveMoveTolerance = () => {
    if (moveToleranceMs === props.data.latestContactMoveToleranceMs) return;
    void props.runAction('latest-contact-move-tolerance', () => setLatestContactMoveToleranceMs(moveToleranceMs));
  };

  const saveHoverMovePolicy = () => {
    if (hoverMovePolicy === props.data.hoverMovePolicy) return;
    void props.runAction('hover-move-policy', () => setHoverMovePolicy(hoverMovePolicy));
  };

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

  return (
    <div className="settings-page">
      <div className="settings-tabs" role="tablist" aria-label="设置分类">
        <SettingsTabButton active={tab === 'general'} label="通用" onClick={() => setTab('general')} />
        <SettingsTabButton active={tab === 'advanced'} label="高级" onClick={() => setTab('advanced')} />
        <SettingsTabButton active={tab === 'about'} label="关于" onClick={() => setTab('about')} />
      </div>

      <div className="settings-tab-panel" role="tabpanel">
        {tab === 'general' ? (
          <div className="settings-general-stack">
            <section className="settings-section">
              <div className="settings-section__header">
                <AppWindow aria-hidden="true" />
                <h2>窗口行为</h2>
              </div>
              <div className="settings-toggle-list">
                <SettingsToggleRow
                  icon={<Power aria-hidden="true" />}
                  title="开机自启"
                  description="随 Windows 登录自动运行并驻留系统托盘。"
                  checked={props.data.launchAtStartup}
                  disabled={props.busyKey === 'launch-at-startup'}
                  onChange={(enabled) => void props.runAction('launch-at-startup', () => setLaunchAtStartup(enabled))}
                />
                <SettingsToggleRow
                  icon={<Eye aria-hidden="true" />}
                  title="在主页面显示开机自启"
                  description="控制主页面顶部是否显示开机自启开关。"
                  checked={props.data.showLaunchAtStartupOnMainPage}
                  disabled={props.busyKey === 'show-launch-at-startup-on-main-page'}
                  onChange={(enabled) => void props.runAction('show-launch-at-startup-on-main-page', () => props.setShowLaunchAtStartupOnMainPage(enabled))}
                />
              </div>
            </section>
            <section className="settings-section">
              <div className="settings-section__header">
                <Crosshair aria-hidden="true" />
                <h2>笔输入</h2>
              </div>
              <div className="settings-toggle-list">
                <SettingsToggleRow
                  icon={<Crosshair aria-hidden="true" />}
                  title="智能落笔校准"
                  description="识别缓慢悬浮对准后的精确落笔，修正 hover 切换为 touch 时的坐标跳变，使笔迹从悬浮光标位置开始。"
                  checked={props.data.preciseAnchorCorrectionEnabled}
                  disabled={props.busyKey === 'precise-anchor-correction'}
                  onChange={(enabled) => void props.runAction('precise-anchor-correction', () => setPreciseAnchorCorrectionEnabled(enabled))}
                />
                {props.data.pointerOutputSupported ? (
                  <SettingsToggleRow
                    icon={<MousePointer aria-hidden="true" />}
                    title="鼠标输出兼容模式"
                    description="部分应用只读取鼠标事件，无法接收 Windows Ink 笔输入。开启后改用绝对坐标鼠标事件，立即生效；开启期间压感不可用。"
                    checked={props.data.pointerOutput === 'mouse'}
                    disabled={props.busyKey === 'pointer-output'}
                    onChange={(enabled) => void props.runAction('pointer-output', () => setPointerOutput(enabled ? 'mouse' : 'pen'))}
                  />
                ) : null}
              </div>
            </section>
            <section className="settings-section">
              <div className="settings-section__header">
                <Cable aria-hidden="true" />
                <h2>有线连接</h2>
              </div>
              <div className="settings-toggle-list">
                <div className="settings-input-row">
                  <div className="settings-toggle-row__icon"><Cable aria-hidden="true" /></div>
                  <div className="settings-toggle-row__copy">
                    <label className="settings-toggle-row__title" htmlFor="usb-interface">USB 设备接口</label>
                    <p>默认接口：FF/50/01；自定义时输入 6 位十六进制值，斜杠自动插入。</p>
                  </div>
                  <TextInput
                    id="usb-interface"
                    className="settings-input-row__field"
                    value={usbInterface}
                    disabled={props.busyKey === 'usb-interface'}
                    placeholder="FF/50/01"
                    maxLength={8}
                    inputMode="text"
                    autoComplete="off"
                    spellCheck={false}
                    pattern="[0-9A-Fa-f]{2}/[0-9A-Fa-f]{2}/[0-9A-Fa-f]{2}"
                    aria-label="USB 设备接口"
                    onChange={(event) => setUsbInterfaceValue(formatUsbInterfaceInput(event.target.value))}
                    onBlur={saveUsbInterface}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter') event.currentTarget.blur();
                    }}
                  />
                  <button type="button" className="ui-button ui-button--ghost settings-input-row__scan" onClick={() => setUsbScannerOpen(true)}>
                    <ScanLine aria-hidden="true" />
                    扫描设备
                  </button>
                </div>
              </div>
            </section>
          </div>
        ) : null}

        {tab === 'advanced' ? (
          <div className="settings-advanced-stack">
            <section className="settings-policy-card">
              <header className="settings-policy-card__header">
                <div className="settings-policy-card__icon"><Gauge aria-hidden="true" /></div>
                <div>
                  <h2>降低延迟策略</h2>
                  <p>在高频连续输入时，按需减少积压或优先处理新笔迹。</p>
                </div>
              </header>
              <div className="settings-policy-card__body">
                <div className="settings-range-row settings-range-row--hover">
                  <div className="settings-range-row__copy">
                    <span>Hover 轨迹保留</span>
                    <strong>{HOVER_MOVE_POLICIES[hoverMovePolicy].label}</strong>
                  </div>
                  <input
                    type="range"
                    min="0"
                    max="3"
                    step="1"
                    value={hoverMovePolicy}
                    disabled={props.busyKey === 'hover-move-policy'}
                    aria-label="Hover 轨迹保留策略"
                    onChange={(event) => setHoverMovePolicyLevel(Number(event.target.value) as HoverMovePolicyLevel)}
                    onPointerUp={saveHoverMovePolicy}
                    onKeyUp={saveHoverMovePolicy}
                  />
                  <div className="settings-range-ticks" aria-hidden="true">
                    {HOVER_MOVE_POLICIES.map((policy) => <span key={policy.level}>{policy.label}</span>)}
                  </div>
                  <p>{HOVER_MOVE_POLICIES[hoverMovePolicy].description}</p>
                </div>
                <SettingsToggleRow
                  title="单笔最新优先"
                  description="同一笔迹积压时，只保留最新移动点，降低长笔迹延迟。"
                  consequence="后果：笔迹细节可能减少，快速转折可能被简化。"
                  checked={props.data.latestContactMoveOnly}
                  disabled={props.busyKey === 'latest-contact-move-only'}
                  onChange={(enabled) => void props.runAction('latest-contact-move-only', () => setLatestContactMoveOnly(enabled))}
                />
                <div className="settings-range-row">
                  <div className="settings-range-row__copy">
                    <span>积压保留窗口</span>
                    <strong>{moveToleranceMs} ms</strong>
                  </div>
                  <input
                    type="range"
                    min="0"
                    max="100"
                    step="1"
                    value={moveToleranceMs}
                    disabled={!props.data.latestContactMoveOnly || props.busyKey === 'latest-contact-move-tolerance'}
                    aria-label="单笔最新优先积压保留窗口"
                    onChange={(event) => setMoveToleranceMs(Number(event.target.value))}
                    onPointerUp={saveMoveTolerance}
                    onKeyUp={saveMoveTolerance}
                  />
                  <p>允许窗口内的移动点继续排队；0 ms 表示直接由最新点顶替。</p>
                </div>
                <SettingsToggleRow
                  title="新笔抢占旧笔"
                  description="新笔落下时，终止上一笔的待处理输入并立即切换。"
                  consequence="后果：上一笔可能提前中断或缺少收尾。"
                  checked={props.data.preemptPreviousStroke}
                  disabled={props.busyKey === 'preempt-previous-stroke'}
                  onChange={(enabled) => void props.runAction('preempt-previous-stroke', () => setPreemptPreviousStroke(enabled))}
                />
              </div>
            </section>
          </div>
        ) : null}

        {tab === 'about' ? (
          <section className="settings-about">
            <div className="settings-about-card">
              <div className="settings-about__identity">
                <div className="settings-about__mark">
                  <img src={foregroundIcon} alt="AirSlate" />
                </div>
                <div className="settings-about__copy">
                  <h3>AirSlate PC Server</h3>
                  <div className="settings-about__meta">
                    <span className="settings-badge">版本 v{props.updater.currentVersion ?? '读取中'}</span>
                    <UpdateStatus updater={props.updater} />
                  </div>
                </div>
              </div>
              <div className="settings-about__actions">
                <button type="button" className="ui-button ui-button--ghost settings-about-action" onClick={props.onOpenGithub}>
                  <ExternalLink aria-hidden="true" />
                  GitHub
                </button>
                <UpdateAction distribution={props.data.distribution} onOpenReleases={props.onOpenReleases} updater={props.updater} />
              </div>
            </div>
            <AboutUpdateSection updater={props.updater} />
            {props.updater.supported ? (
              <div className="settings-toggle-list">
                <SettingsToggleRow
                  icon={<FlaskConical aria-hidden="true" />}
                  title="接收测试版更新"
                  description="开启后检查更新也会提供测试版，可提前体验新功能，但可能不够稳定。关闭后只提供正式版，已安装的测试版会保留到更新的正式版发布。"
                  checked={props.data.updateChannel === 'prerelease'}
                  disabled={props.busyKey === 'update-channel' || props.updater.phase === 'installing'}
                  onChange={(enabled) => void props.runAction('update-channel', async () => {
                    await setUpdateChannel(enabled ? 'prerelease' : 'stable');
                    await props.updater.checkForUpdates();
                  })}
                />
              </div>
            ) : null}
            <div className="settings-about-community">
              <button type="button" className="settings-about-community__item" onClick={props.onOpenGithub}>
                <Star aria-hidden="true" />
                <span><strong>给项目点个 Star</strong><small>如果 AirSlate 对你有所帮助，欢迎在 GitHub 点亮 Star，支持项目持续改进。</small></span>
                <ExternalLink aria-hidden="true" />
              </button>
              <button type="button" className="settings-about-community__item" onClick={props.onOpenRoadmap}>
                <Map aria-hidden="true" />
                <span><strong>开发规划</strong><small>查看项目接下来的开发计划与进展。</small></span>
                <ExternalLink aria-hidden="true" />
              </button>
              <button type="button" className="settings-about-community__item" onClick={props.onOpenIssues}>
                <CircleHelp aria-hidden="true" />
                <span><strong>问题反馈</strong><small>遇到 Bug 或异常行为，请前往 GitHub Issues 反馈。</small></span>
                <ExternalLink aria-hidden="true" />
              </button>
              <button type="button" className="settings-about-community__item" onClick={props.onOpenDiscussions}>
                <MessagesSquare aria-hidden="true" />
                <span><strong>交流讨论</strong><small>交流想法、提出建议、关注开发动态、提出问题或查找解决方案。</small></span>
                <ExternalLink aria-hidden="true" />
              </button>
            </div>
            <section className="settings-about-thanks" aria-labelledby="settings-about-thanks-title">
              <h3 id="settings-about-thanks-title">致谢</h3>
              <p>感谢 <button type="button" className="settings-about-thanks__link" onClick={() => props.onOpenExternal('https://github.com/Hibanaw')}>@Hibanaw</button> 为 macOS 平台提供基本支持（<button type="button" className="settings-about-thanks__link" onClick={() => props.onOpenExternal('https://github.com/2doright/airslate-pc-server/pull/6')}>PR #6</button>）</p>
              <p>感谢 <button type="button" className="settings-about-thanks__link" onClick={() => props.onOpenExternal('https://github.com/octopustank')}>@octopustank</button> 为 Linux 平台提供基本支持（<button type="button" className="settings-about-thanks__link" onClick={() => props.onOpenExternal('https://github.com/2doright/airslate-pc-server/pull/78')}>PR #78</button>）</p>
            </section>
          </section>
        ) : null}
      </div>
      {usbScannerOpen ? <UsbScanDialog onClose={() => setUsbScannerOpen(false)} /> : null}
    </div>
  );
}

function AboutUpdateSection(props: {
  updater: AppUpdaterState;
}) {
  const { info, phase, progress } = props.updater;
  const hasUpdate = Boolean(info?.availableVersion && info.availableVersion !== info.currentVersion && phase !== 'up-to-date');
  const highlights = info ? extractReleaseHighlights(info.notes) : '';

  if (!props.updater.supported || (!hasUpdate && phase !== 'installing')) return null;

  return (
    <section className="settings-about-update">
      {hasUpdate && info ? (
        <div className="settings-about-update__available">
          <div className="settings-about-update__title">发现新版本 v{info.availableVersion}</div>
          {highlights ? <div className="settings-about-update__notes">{highlights}</div> : <p>此版本包含功能改进与问题修复。</p>}
          {phase === 'installing' && progress !== null ? (
            <div className="settings-about-update__progress" aria-label={`更新进度 ${Math.round(progress * 100)}%`}>
              <span style={{ width: `${Math.round(progress * 100)}%` }} />
            </div>
          ) : null}
        </div>
      ) : null}

    </section>
  );
}

function extractReleaseHighlights(notes: string): string {
  const match = notes.match(/(?:^|\n)##\s*重点更新\s*\n([\s\S]*?)(?=\n##\s|$)/i);
  return match?.[1].trim() ?? '';
}

function UpdateStatus(props: { updater: AppUpdaterState }) {
  const { updater } = props;
  if (!updater.supported) return <span>当前平台暂不支持自动更新</span>;
  if (updater.error) return <span className="settings-update-status--error">网络错误，请重试</span>;
  if (updater.phase === 'checking') return <span>正在检查更新…</span>;
  if (updater.phase === 'installing') return <span>正在安装更新…</span>;
  if (updater.phase === 'up-to-date') return <span className="settings-update-status--success">当前已是最新版本</span>;
  if (updater.info?.availableVersion && updater.info.availableVersion !== updater.info.currentVersion) {
    return <span className="settings-update-status--available">发现新版本 v{updater.info.availableVersion}</span>;
  }
  return <span>尚未检查更新</span>;
}

function UpdateAction(props: { distribution: AppBootstrapDto['distribution']; onOpenReleases: () => void; updater: AppUpdaterState }) {
  const { info, phase } = props.updater;
  if (!props.updater.supported) return null;
  const hasUpdate = Boolean(info?.availableVersion && info.availableVersion !== info.currentVersion && phase !== 'up-to-date');
  if (hasUpdate) {
    if (props.distribution === 'portable') {
      return <button type="button" className="ui-button ui-button--primary settings-about-action" onClick={props.onOpenReleases}>前往下载</button>;
    }
    return <button type="button" className="ui-button ui-button--primary settings-about-action" onClick={() => void props.updater.installUpdate()} disabled={phase === 'installing'}>{phase === 'installing' ? '正在更新…' : `更新到 v${info?.availableVersion ?? ''}`}</button>;
  }
  return <button type="button" className="ui-button ui-button--ghost settings-about-action" onClick={() => void props.updater.checkForUpdates()} disabled={phase === 'checking'}>{phase === 'checking' ? '正在检查…' : '检查更新'}</button>;
}

function SettingsToggleRow(props: {
  icon?: ReactNode;
  title: string;
  description: string;
  consequence?: string;
  checked: boolean;
  disabled: boolean;
  onChange: (enabled: boolean) => void;
}) {
  return (
    <div className="settings-toggle-row">
      {props.icon ? <div className="settings-toggle-row__icon">{props.icon}</div> : null}
      <div className="settings-toggle-row__copy">
        <h3 className="settings-toggle-row__title">{props.title}</h3>
        <p>{props.description}</p>
        {props.consequence ? <p className="settings-toggle-row__consequence">{props.consequence}</p> : null}
      </div>
      <Switch checked={props.checked} disabled={props.disabled} ariaLabel={props.title} onChange={props.onChange} />
    </div>
  );
}

function SettingsTabButton(props: { active: boolean; label: string; onClick: () => void }) {
  return (
    <button type="button" role="tab" aria-selected={props.active} className={props.active ? 'settings-tab settings-tab--active' : 'settings-tab'} onClick={props.onClick}>
      {props.label}
    </button>
  );
}

function formatUsbInterfaceInput(value: string) {
  if (/[^0-9a-f/]/i.test(value)) return '';
  const hex = value.replace(/\//g, '').toUpperCase();
  if (hex.length > 6) return '';
  return [hex.slice(0, 2), hex.slice(2, 4), hex.slice(4, 6)].filter(Boolean).join('/');
}

const DEFAULT_USB_INTERFACE = 'FF/50/01';

function displayUsbInterfaceInput(value: string) {
  return value === DEFAULT_USB_INTERFACE ? '' : formatUsbInterfaceInput(value);
}

function isCompleteUsbInterface(value: string) {
  return /^[0-9A-F]{2}\/[0-9A-F]{2}\/[0-9A-F]{2}$/.test(value);
}
