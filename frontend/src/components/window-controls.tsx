import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';

/** Caption buttons for the undecorated Windows and Linux window. */
export function WindowControls(props: { onError: (error: unknown) => void }) {
  const [maximized, setMaximized] = useState(false);
  const { onError } = props;

  useEffect(() => {
    const window = getCurrentWindow();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const sync = () => {
      void window.isMaximized()
        .then((value) => { if (!disposed) setMaximized(value); })
        .catch(onError);
    };
    sync();
    void window.onResized(sync)
      .then((remove) => (disposed ? remove() : (unlisten = remove)))
      .catch(onError);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [onError]);

  const run = (action: () => Promise<void>) => () => void action().catch(onError);

  return (
    <div className="window-controls">
      <button type="button" className="window-controls__button" aria-label="最小化" title="最小化" onClick={run(() => getCurrentWindow().minimize())}>
        <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 5h10" /></svg>
      </button>
      <button
        type="button"
        className="window-controls__button"
        aria-label={maximized ? '向下还原' : '最大化'}
        title={maximized ? '向下还原' : '最大化'}
        onClick={run(() => getCurrentWindow().toggleMaximize())}
      >
        {maximized ? (
          <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M2.5 2.5V.5h7v7h-2" /><rect x=".5" y="2.5" width="7" height="7" /></svg>
        ) : (
          <svg viewBox="0 0 10 10" aria-hidden="true"><rect x=".5" y=".5" width="9" height="9" /></svg>
        )}
      </button>
      <button type="button" className="window-controls__button window-controls__button--close" aria-label="关闭" title="关闭" onClick={run(() => getCurrentWindow().close())}>
        <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M.5.5l9 9M9.5.5l-9 9" /></svg>
      </button>
    </div>
  );
}
