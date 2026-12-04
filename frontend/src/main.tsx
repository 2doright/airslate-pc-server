import { Component, StrictMode, type ErrorInfo, type ReactNode } from 'react';
import ReactDOM from 'react-dom/client';
import { WindowControls } from './components/window-controls';
import { IS_MACOS } from './lib/platform';
import './styles.css';

function formatError(error: unknown) {
  if (error instanceof Error) {
    return error.stack ?? `${error.name}: ${error.message}`;
  }
  return String(error);
}

function BootErrorView(props: { title: string; error: string }) {
  return (
    <div className="fatal">
      <div className="fatal__titlebar" data-tauri-drag-region>
        {IS_MACOS ? null : <WindowControls onError={(error) => console.error(error)} />}
      </div>
      <div className="fatal__body">
        <div className="fatal__card">
          <div className="fatal__eyebrow">AirSlate Desktop Fatal Error</div>
          <h1 className="fatal__title">{props.title}</h1>
          <pre className="fatal__trace">{props.error}</pre>
        </div>
      </div>
    </div>
  );
}

class AppErrorBoundary extends Component<{ children: ReactNode }, { error: string | null }> {
  state = { error: null };

  static getDerivedStateFromError(error: unknown) {
    return { error: formatError(error) };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    this.setState({ error: `${formatError(error)}\n\n${info.componentStack}` });
  }

  render() {
    if (this.state.error) {
      return <BootErrorView title="首屏渲染失败" error={this.state.error} />;
    }

    return this.props.children;
  }
}

const rootElement = document.getElementById('root');

if (!rootElement) {
  throw new Error('missing root element');
}

const root = ReactDOM.createRoot(rootElement);

function renderFatal(title: string, error: unknown) {
  root.render(<BootErrorView title={title} error={formatError(error)} />);
}

window.addEventListener('error', (event) => {
  renderFatal('启动阶段发生脚本错误', event.error ?? event.message);
});

window.addEventListener('unhandledrejection', (event) => {
  renderFatal('启动阶段发生未处理 Promise 错误', event.reason);
});

import('./App')
  .then(({ App }) => {
    root.render(
      <StrictMode>
        <AppErrorBoundary>
          <App />
        </AppErrorBoundary>
      </StrictMode>,
    );
  })
  .catch((error) => {
    renderFatal('前端模块加载失败', error);
  });
