import { useEffect, useState, type CSSProperties } from 'react';
import {
  setHoverMovePolicy,
  setLatestContactMoveOnly,
  setLatestContactMoveToleranceMs,
  setPointerOutput,
  setPreciseAnchorCorrectionEnabled,
  setPreemptPreviousStroke,
  setStrokeSmoothingEnabled,
  type AppBootstrapDto,
  type HoverMovePolicyLevel,
} from '../lib/tauri';
import { PressureCurveEditor } from './pressure-curve-editor';
import { Card, Row, Section, Segmented, Switch } from './ui';

const HOVER_MOVE_POLICIES: ReadonlyArray<{ value: HoverMovePolicyLevel; label: string; description: string }> = [
  { value: 0, label: '完整轨迹', description: '不跳过任何 hover 点，保留原始轨迹（默认）。' },
  { value: 1, label: '轻度降采样', description: '相邻点间隔不足 4 ms 时合并，保留大部分轨迹细节。' },
  { value: 2, label: '中度降采样', description: '相邻点间隔不足 8 ms 时合并，降低积压并保留主要轨迹。' },
  { value: 3, label: '最新点', description: '积压时只保留最新轨迹点，延迟最低但会跳过更多点。' },
];

export function PenPage(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  runAction: (key: string, action: () => Promise<unknown>) => Promise<void>;
}) {
  const { data, busyKey, runAction } = props;
  const [moveToleranceMs, setMoveToleranceMs] = useState(data.latestContactMoveToleranceMs);
  useEffect(() => setMoveToleranceMs(data.latestContactMoveToleranceMs), [data.latestContactMoveToleranceMs]);

  const saveMoveTolerance = () => {
    if (moveToleranceMs === data.latestContactMoveToleranceMs) return;
    void runAction('latest-contact-move-tolerance', () => setLatestContactMoveToleranceMs(moveToleranceMs));
  };

  return (
    <div className="page">
      <Section title="压感曲线" description="拖动控制点调整笔尖压力与输出压感的映射关系。">
        <PressureCurveEditor curve={data.pressureCurve} busy={busyKey === 'pressure'} runAction={runAction} />
      </Section>

      <Section title="笔输入">
        <Card className="list">
          <Row
            title="智能落笔校准"
            description="识别缓慢悬浮对准后的精确落笔，修正 hover 切换为 touch 时的坐标跳变，使笔迹从悬浮光标位置开始。"
            control={(
              <Switch
                ariaLabel="智能落笔校准"
                checked={data.preciseAnchorCorrectionEnabled}
                disabled={busyKey === 'precise-anchor-correction'}
                onChange={(enabled) => void runAction('precise-anchor-correction', () => setPreciseAnchorCorrectionEnabled(enabled))}
              />
            )}
          />
          {data.strokeSmoothingSupported ? (
            <Row
              title="笔迹平滑"
              description="对接触笔迹启用速度自适应滤波，抑制起笔与慢画微抖，快速排线时保持低延迟跟踪；不影响悬停光标与落笔定位。"
              control={(
                <Switch
                  ariaLabel="笔迹平滑"
                  checked={data.strokeSmoothingEnabled}
                  disabled={busyKey === 'stroke-smoothing'}
                  onChange={(enabled) => void runAction('stroke-smoothing', () => setStrokeSmoothingEnabled(enabled))}
                />
              )}
            />
          ) : null}
        </Card>
        {data.pointerOutputSupported ? (
          <Card className="list">
            <Row
              title="鼠标输出模式"
              description="部分应用只读取鼠标事件，无法接收 Windows Ink 笔输入。开启后改用绝对坐标鼠标事件，立即生效；开启期间压感不可用。"
              control={(
                <Switch
                  ariaLabel="鼠标输出模式"
                  checked={data.pointerOutput === 'mouse'}
                  disabled={busyKey === 'pointer-output'}
                  onChange={(enabled) => void runAction('pointer-output', () => setPointerOutput(enabled ? 'mouse' : 'pen'))}
                />
              )}
            />
          </Card>
        ) : null}
      </Section>

      <Section title="降低延迟" description="在高频连续输入时，按需减少积压或优先处理新笔迹。">
        <Card className="list">
          <Row
            title="Hover 轨迹保留"
            description={HOVER_MOVE_POLICIES[data.hoverMovePolicy].description}
            control={(
              <Segmented
                ariaLabel="Hover 轨迹保留策略"
                value={data.hoverMovePolicy}
                disabled={busyKey === 'hover-move-policy'}
                options={HOVER_MOVE_POLICIES}
                onChange={(level) => void runAction('hover-move-policy', () => setHoverMovePolicy(level))}
              />
            )}
          />
          <Row
            title="单笔最新优先"
            description="同一笔迹积压时，只保留最新移动点，降低长笔迹延迟。"
            note="后果：笔迹细节可能减少，快速转折可能被简化。"
            control={(
              <Switch
                ariaLabel="单笔最新优先"
                checked={data.latestContactMoveOnly}
                disabled={busyKey === 'latest-contact-move-only'}
                onChange={(enabled) => void runAction('latest-contact-move-only', () => setLatestContactMoveOnly(enabled))}
              />
            )}
          />
          <Row
            className="row--nested"
            disabled={!data.latestContactMoveOnly}
            htmlFor="move-tolerance"
            title="积压保留窗口"
            description="允许窗口内的移动点继续排队；0 ms 表示直接由最新点顶替。"
            control={(
              <div className="range">
                <input
                  id="move-tolerance"
                  type="range"
                  min="0"
                  max="100"
                  step="1"
                  value={moveToleranceMs}
                  style={{ '--range-progress': `${moveToleranceMs}%` } as CSSProperties}
                  disabled={!data.latestContactMoveOnly || busyKey === 'latest-contact-move-tolerance'}
                  onChange={(event) => setMoveToleranceMs(Number(event.target.value))}
                  onPointerUp={saveMoveTolerance}
                  onKeyUp={saveMoveTolerance}
                />
                <output htmlFor="move-tolerance" className="range__value">{moveToleranceMs} ms</output>
              </div>
            )}
          />
          <Row
            title="新笔抢占旧笔"
            description="新笔落下时，终止上一笔的待处理输入并立即切换。"
            note="后果：上一笔可能提前中断或缺少收尾。"
            control={(
              <Switch
                ariaLabel="新笔抢占旧笔"
                checked={data.preemptPreviousStroke}
                disabled={busyKey === 'preempt-previous-stroke'}
                onChange={(enabled) => void runAction('preempt-previous-stroke', () => setPreemptPreviousStroke(enabled))}
              />
            )}
          />
        </Card>
      </Section>
    </div>
  );
}
