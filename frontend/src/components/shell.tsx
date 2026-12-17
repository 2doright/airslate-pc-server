import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { ChevronRight, PanelLeftClose, PanelLeftOpen } from 'lucide-react';
import { cn } from '../lib/cn';
import { IS_MACOS } from '../lib/platform';
import type { SidebarPreferences } from '../lib/sidebar';
import { WindowControls } from './window-controls';

export type NavItem = { key: string; label: string; icon: ReactNode; active: boolean; tag?: string; onClick: () => void };
/** A non-navigable heading for a mode whose pages are listed beneath it. */
export type NavParent = { key: string; label: string; icon: ReactNode; children: NavItem[] };
export type NavGroup = { key: string; label?: string; items: Array<NavItem | NavParent> };

const TOGGLE_SHORTCUT = IS_MACOS ? '⌘B' : 'Ctrl+B';
const PEEK_OPEN_DELAY_MS = 120;
const PEEK_CLOSE_DELAY_MS = 220;
const MIN_SIDEBAR_WIDTH_PX = 152;
const MAX_SIDEBAR_WIDTH_PX = 240;

export function Shell(props: {
  brandName: string;
  navGroups: NavGroup[];
  footerNav: NavItem[];
  /** Rows that appear on their own (such as a found update) go above the footer navigation, so its click targets never move. */
  sidebarNotice: (rail: boolean) => ReactNode;
  sidebarStatus: (rail: boolean) => ReactNode;
  sidebar: SidebarPreferences;
  title: string;
  titleParent?: string;
  actions?: ReactNode;
  onWindowError: (error: unknown) => void;
  children: ReactNode;
}) {
  const { pinned, setPinned, autoExpand } = props.sidebar;
  const canPeek = !pinned && autoExpand;
  const [peeking, setPeeking] = useState(false);
  const [expandedWidth, setExpandedWidth] = useState<number | null>(null);
  const peekTimer = useRef<number | undefined>(undefined);
  const asideRef = useRef<HTMLElement>(null);
  const hovered = useRef(false);
  const rail = !pinned && !peeking;
  const navMeasureKey = props.navGroups
    .map((group) => `${group.label ?? ''}:${group.items.map((item) => ('children' in item ? `${item.label}[${item.children.map((child) => `${child.label}|${child.tag ?? ''}`).join(',')}]` : `${item.label}|${item.tag ?? ''}`)).join(';')}`)
    .join('/');

  // Measure the expanded sidebar's natural header+nav width before paint so width transitions stay
  // numeric across WebKit/WebView2/WebKitGTK without shifting layout when footer status changes.
  useLayoutEffect(() => {
    const aside = asideRef.current;
    if (!aside) return;

    const wasRail = aside.classList.contains('sidebar--rail');
    aside.classList.add('sidebar--measuring');
    if (wasRail) aside.classList.remove('sidebar--rail');
    aside.style.width = 'max-content';
    const naturalWidth = Math.ceil(aside.getBoundingClientRect().width);
    aside.style.width = '';
    if (wasRail) aside.classList.add('sidebar--rail');
    void aside.offsetWidth;
    aside.classList.remove('sidebar--measuring');

    if (naturalWidth > 0) {
      const clamped = Math.min(MAX_SIDEBAR_WIDTH_PX, Math.max(MIN_SIDEBAR_WIDTH_PX, naturalWidth));
      setExpandedWidth((current) => (current === clamped ? current : clamped));
    }
  }, [props.brandName, navMeasureKey]);

  // Keyboard focus is read from the live DOM, so a focused control that unmounts cannot leave it
  // stale, and a mouse click (which focuses without :focus-visible) does not hold the overlay open.
  const keyboardFocusInside = () => {
    const active = document.activeElement;
    return active instanceof HTMLElement && Boolean(asideRef.current?.contains(active)) && active.matches(':focus-visible');
  };

  const syncPeek = () => {
    window.clearTimeout(peekTimer.current);
    const opening = hovered.current || keyboardFocusInside();
    peekTimer.current = window.setTimeout(
      () => setPeeking(hovered.current || keyboardFocusInside()),
      opening ? PEEK_OPEN_DELAY_MS : PEEK_CLOSE_DELAY_MS,
    );
  };

  useEffect(() => {
    if (canPeek) {
      syncPeek();
      return;
    }
    window.clearTimeout(peekTimer.current);
    setPeeking(false);
  }, [canPeek]);

  // Any re-render (for example a focused control disappearing) re-checks whether the overlay is still wanted.
  useEffect(() => {
    if (canPeek && peeking && !hovered.current && !keyboardFocusInside()) syncPeek();
  });

  useEffect(() => () => window.clearTimeout(peekTimer.current), []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const modifier = IS_MACOS ? event.metaKey : event.ctrlKey;
      if (modifier && !event.shiftKey && !event.altKey && !event.repeat && event.key.toLowerCase() === 'b') {
        event.preventDefault();
        setPinned((value) => !value);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [setPinned]);

  useEffect(() => {
    if (!canPeek) return;
    // Escape dismisses the overlay in place; it opens again on the next pointer entry or focus move.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      hovered.current = false;
      window.clearTimeout(peekTimer.current);
      setPeeking(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [canPeek]);

  const onPointerPresence = (inside: boolean) => {
    hovered.current = inside;
    if (canPeek) syncPeek();
  };

  const onFocusChange = () => {
    if (canPeek) syncPeek();
  };

  const pinLabel = `${pinned ? '收起侧边栏' : '固定侧边栏'}（${TOGGLE_SHORTCUT}）`;
  const togglePinned = () => setPinned((value) => !value);
  const appStyle = expandedWidth
    ? ({ '--sidebar-width': `${expandedWidth}px` } as CSSProperties)
    : undefined;

  return (
    <div
      className={cn('app', IS_MACOS && 'app--macos', !pinned && 'app--sidebar-collapsed')}
      style={appStyle}
    >
      <header className="toolbar" data-tauri-drag-region>
        <h1 className="toolbar__title" data-tauri-drag-region>
          {props.titleParent ? (
            <>
              <span className="toolbar__crumb" data-tauri-drag-region>{props.titleParent}</span>
              <ChevronRight className="toolbar__crumb-separator" aria-hidden="true" />
            </>
          ) : null}
          {props.title}
        </h1>
        <div className="toolbar__spacer" data-tauri-drag-region />
        {props.actions ? <div className="toolbar__actions">{props.actions}</div> : null}
        {IS_MACOS ? null : <WindowControls onError={props.onWindowError} />}
      </header>

      <div className="app__body">
        <div className="sidebar-slot">
          <aside
            ref={asideRef}
            className={cn('sidebar', rail && 'sidebar--rail', !pinned && !rail && 'sidebar--peek')}
            onMouseEnter={() => onPointerPresence(true)}
            onMouseLeave={() => onPointerPresence(false)}
            onFocusCapture={onFocusChange}
            onBlurCapture={onFocusChange}
          >
            <div className="sidebar__header">
              <span className="sidebar__brand" aria-hidden={rail || undefined}>{props.brandName}</span>
              <button
                type="button"
                className="sidebar-toggle-button"
                aria-label={pinLabel}
                aria-pressed={pinned}
                title={pinLabel}
                onClick={togglePinned}
              >
                {pinned ? <PanelLeftClose aria-hidden="true" /> : <PanelLeftOpen aria-hidden="true" />}
              </button>
            </div>
            <nav className="sidebar__nav" aria-label="主导航">
              {props.navGroups.map((group, index) => (
                <section key={group.key} className="nav-group" aria-label={group.label}>
                  {index > 0 ? <div className="sidebar__divider" role="separator" /> : null}
                  {group.label ? <h2 className="nav-group__label">{group.label}</h2> : null}
                  <NavList items={group.items} rail={rail} />
                </section>
              ))}
            </nav>
            <div className="sidebar__footer">
              {props.sidebarNotice(rail)}
              <div className="sidebar__divider" role="separator" />
              <nav aria-label="应用">
                <NavList items={props.footerNav} rail={rail} />
              </nav>
              <div className="sidebar__divider" role="separator" />
              {props.sidebarStatus(rail)}
            </div>
          </aside>
        </div>

        <main className="content">
          <div className="content__inner">{props.children}</div>
        </main>
      </div>
    </div>
  );
}

function NavList(props: { items: Array<NavItem | NavParent>; rail: boolean; nested?: boolean; labelledBy?: string }) {
  return (
    <ul className={cn('nav-list', props.nested && 'nav-list--nested')} aria-labelledby={props.labelledBy}>
      {props.items.map((item) => ('children' in item ? (
        <li key={item.key}>
          <h3 className="nav-parent__row" id={`nav-parent-${item.key}`} title={props.rail ? item.label : undefined}>
            <span className="nav-item__icon" aria-hidden="true">{item.icon}</span>
            <span className="nav-parent__label">{item.label}</span>
          </h3>
          <NavList items={item.children} rail={props.rail} nested labelledBy={`nav-parent-${item.key}`} />
        </li>
      ) : (
        <li key={item.key}>
          <button
            type="button"
            className={cn('nav-item', item.active && 'nav-item--active')}
            aria-current={item.active ? 'page' : undefined}
            aria-label={props.rail || item.tag ? [item.label, item.tag].filter(Boolean).join('，') : undefined}
            title={props.rail ? [item.label, item.tag].filter(Boolean).join(' · ') : undefined}
            onClick={item.onClick}
          >
            <span className="nav-item__icon" aria-hidden="true">{item.icon}</span>
            <span className="nav-item__label">{item.label}</span>
            {item.tag ? <span className="nav-item__tag" aria-hidden="true">{item.tag}</span> : null}
          </button>
        </li>
      )))}
    </ul>
  );
}
