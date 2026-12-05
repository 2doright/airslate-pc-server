import { ArrowUpRight, CircleHelp, ExternalLink, Map as MapIcon, MessagesSquare, Star } from 'lucide-react';
import logo from '../assets/logo.svg';
import type { AppUpdaterState } from '../hooks/use-app-updater';
import { setUpdateChannel, type AppBootstrapDto } from '../lib/tauri';
import { Badge, Button, Card, Row, Section, Switch } from './ui';

const GITHUB_URL = 'https://github.com/2doright/airslate-pc-server';
const RELEASES_URL = `${GITHUB_URL}/releases`;
export const ROADMAP_URL = `${GITHUB_URL}/discussions/23`;

const COMMUNITY_LINKS = [
  { icon: <Star />, title: '给项目点个 Star', description: '如果 AirSlate 对你有所帮助，欢迎在 GitHub 点亮 Star，支持项目持续改进。', url: GITHUB_URL },
  { icon: <MapIcon />, title: '开发规划', description: '查看项目接下来的开发计划与进展。', url: ROADMAP_URL },
  { icon: <CircleHelp />, title: '问题反馈', description: '遇到 Bug 或异常行为，请前往 GitHub Issues 反馈。', url: `${GITHUB_URL}/issues` },
  { icon: <MessagesSquare />, title: '交流讨论', description: '交流想法、提出建议、关注开发动态、提出问题或查找解决方案。', url: `${GITHUB_URL}/discussions` },
];

const CREDITS = [
  { user: 'Hibanaw', contribution: '为 macOS 平台提供基本支持', pull: 6 },
  { user: 'octopustank', contribution: '为 Linux 平台提供基本支持', pull: 78 },
  { user: 'HechaoYannet', contribution: '为 Windows 平台提供鼠标输出兼容模式', pull: 99 },
];

export function hasAvailableUpdate(updater: AppUpdaterState) {
  const { info, phase } = updater;
  return Boolean(info?.availableVersion && info.availableVersion !== info.currentVersion && phase !== 'up-to-date' && phase !== 'idle');
}

export function AboutPage(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  updater: AppUpdaterState;
  runAction: (key: string, action: () => Promise<unknown>) => Promise<void>;
  onOpenExternal: (url: string) => void;
}) {
  const { updater } = props;

  return (
    <div className="page">
      <Card className="identity list">
        <div className="identity__main">
          <img className="identity__icon" src={logo} alt="" />
          <div className="identity__body">
            <h2>AirSlate PC Server</h2>
            <div className="identity__meta">
              <Badge>v{updater.currentVersion ?? '…'}</Badge>
              <UpdateStatus updater={updater} />
            </div>
          </div>
          <div className="identity__actions">
            <Button onClick={() => props.onOpenExternal(GITHUB_URL)}>
              <ExternalLink aria-hidden="true" />
              GitHub
            </Button>
            <UpdateAction distribution={props.data.distribution} updater={updater} onOpenReleases={() => props.onOpenExternal(RELEASES_URL)} />
          </div>
        </div>
        {updater.supported ? (
          <Row
            title="接收测试版更新"
            control={(
              <Switch
                ariaLabel="接收测试版更新"
                checked={props.data.updateChannel === 'prerelease'}
                disabled={props.busyKey === 'update-channel' || updater.phase === 'installing'}
                onChange={(enabled) => void props.runAction('update-channel', async () => {
                  await setUpdateChannel(enabled ? 'prerelease' : 'stable');
                  await updater.checkForUpdates();
                })}
              />
            )}
          />
        ) : null}
      </Card>

      {hasAvailableUpdate(updater) && updater.info ? (
        <Section title="更新">
          <Card className="list">
            <UpdateNotes info={updater.info} phase={updater.phase} progress={updater.progress} />
          </Card>
        </Section>
      ) : null}

      <Section title="社区">
        <Card className="list">
          {COMMUNITY_LINKS.map((link) => (
            <button key={link.title} type="button" className="link-row" onClick={() => props.onOpenExternal(link.url)}>
              <span className="row__icon" aria-hidden="true">{link.icon}</span>
              <span className="row__body">
                <span className="row__title">{link.title}</span>
                <span className="row__description">{link.description}</span>
              </span>
              <ArrowUpRight className="link-row__arrow" aria-hidden="true" />
            </button>
          ))}
        </Card>
      </Section>

      <Section title="致谢">
        <ul className="credits">
          {CREDITS.map((credit) => (
            <li key={credit.user}>
              感谢{' '}
              <button type="button" className="text-link" onClick={() => props.onOpenExternal(`https://github.com/${credit.user}`)}>@{credit.user}</button>
              {' '}{credit.contribution}（
              <button type="button" className="text-link" onClick={() => props.onOpenExternal(`${GITHUB_URL}/pull/${credit.pull}`)}>PR #{credit.pull}</button>
              ）
            </li>
          ))}
        </ul>
      </Section>
    </div>
  );
}

function UpdateNotes(props: { info: NonNullable<AppUpdaterState['info']>; phase: AppUpdaterState['phase']; progress: AppUpdaterState['progress'] }) {
  const { info, phase, progress } = props;
  const highlights = extractReleaseHighlights(info.notes);

  return (
    <div className="update-notes">
      <div className="update-notes__title">v{info.availableVersion} 更新内容</div>
      {highlights.length > 0 ? (
        <ul className="update-notes__list">
          {highlights.map((item) => <li key={item}>{item}</li>)}
        </ul>
      ) : (
        <p className="update-notes__body">此版本包含功能改进与问题修复。</p>
      )}
      {phase === 'installing' && progress !== null ? (
        <div className="progress" role="progressbar" aria-label="更新进度" aria-valuenow={Math.round(progress * 100)} aria-valuemin={0} aria-valuemax={100}>
          <span style={{ width: `${Math.round(progress * 100)}%` }} />
        </div>
      ) : null}
    </div>
  );
}

/** The items of the release notes' 重点更新 section; wrapped continuation lines join their item, with a space between Latin words. */
function extractReleaseHighlights(notes: string): string[] {
  const match = notes.match(/(?:^|\n)##\s*重点更新\s*\n([\s\S]*?)(?=\n##\s|$)/i);
  const items: string[] = [];
  for (const line of (match?.[1] ?? '').split('\n')) {
    const text = line.trim();
    if (!text) continue;
    const item = text.match(/^(?:[-*+]|\d+\.)\s+(.*)$/);
    if (item || items.length === 0) items.push(item ? item[1] : text);
    else items[items.length - 1] += (/[\p{Script=Latin}\p{N}]$/u.test(items[items.length - 1]) && /^[\p{Script=Latin}\p{N}]/u.test(text) ? ' ' : '') + text;
  }
  return items;
}

function UpdateStatus(props: { updater: AppUpdaterState }) {
  const { updater } = props;
  if (!updater.supported) return <span className="identity__status">当前平台暂不支持自动更新</span>;
  if (updater.error) return <span className="identity__status identity__status--danger">网络错误，请重试</span>;
  if (updater.phase === 'checking') return <span className="identity__status">正在检查更新…</span>;
  if (updater.phase === 'installing') return <span className="identity__status">正在安装更新…</span>;
  if (updater.phase === 'up-to-date') return <span className="identity__status identity__status--success">当前已是最新版本</span>;
  if (hasAvailableUpdate(updater) && updater.info) return <span className="identity__status identity__status--accent">发现新版本 v{updater.info.availableVersion}</span>;
  return <span className="identity__status">尚未检查更新</span>;
}

function UpdateAction(props: { distribution: AppBootstrapDto['distribution']; updater: AppUpdaterState; onOpenReleases: () => void }) {
  const { updater } = props;
  if (!updater.supported) return null;
  if (hasAvailableUpdate(updater)) {
    if (props.distribution === 'portable') return <Button tone="primary" onClick={props.onOpenReleases}>前往下载</Button>;
    return (
      <Button tone="primary" onClick={() => void updater.installUpdate()} disabled={updater.phase === 'installing'}>
        {updater.phase === 'installing' ? '正在更新…' : `更新到 v${updater.info?.availableVersion ?? ''}`}
      </Button>
    );
  }
  return (
    <Button onClick={() => void updater.checkForUpdates()} disabled={updater.phase === 'checking'}>
      {updater.phase === 'checking' ? '正在检查…' : '检查更新'}
    </Button>
  );
}
