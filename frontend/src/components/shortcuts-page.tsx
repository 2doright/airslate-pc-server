import { useMemo, useRef, useState, type ReactNode } from 'react';
import { ArrowUp, Plus, RotateCcw, Trash2 } from 'lucide-react';
import type { ActionDto, AppBootstrapDto, BindingDto, RadialInnerBindingsPayload, RadialInnerSlotId } from '../lib/tauri';
import {
  createShortcutPreset,
  deleteShortcutPreset,
  resetShortcutPreset,
  selectShortcutPreset,
  setBindingKeys,
  setBindingSpecialAction,
  setRadialInnerBindings,
  setRadialInnerEnabled,
} from '../lib/tauri';
import { cn } from '../lib/cn';
import { RadialMenuVisual, orderRadialSlots, radialDirectionAngle, radialDirectionLabel } from './radial-menu-visual';
import { Badge, Button, Card, IconButton, KeyToken, Row, Section, SelectField, Switch, TextInput, useDismiss } from './ui';

export type RecordingMode = 'single' | 'multi';

export type RecordingTarget =
  | { kind: 'binding'; bindingId: string; busyKey: string; mode: RecordingMode }
  | { kind: 'radialOuter'; index: number; busyKey: string; mode: 'multi' };

type RunAction = (key: string, action: () => Promise<unknown>) => Promise<void>;

const DEFAULT_PRESET_ID = 'default';

/** Preset switcher shown in the toolbar while the shortcuts page is open. */
export function PresetControls(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  newPresetName: string;
  setNewPresetName: (value: string) => void;
  runAction: RunAction;
}) {
  const [creating, setCreating] = useState(false);
  const createRef = useRef<HTMLDivElement>(null);
  useDismiss(createRef, creating, () => setCreating(false));
  const activePreset = props.data.presets.find((preset) => preset.active);

  const create = () => {
    const value = props.newPresetName.trim();
    if (!value) return;
    setCreating(false);
    void props.runAction('preset:create', async () => {
      await createShortcutPreset(value);
      props.setNewPresetName('');
    });
  };

  return (
    <div className="preset-controls">
      <SelectField
        className="preset-controls__select"
        ariaLabel="当前快捷键预设"
        value={props.data.activePresetId}
        disabled={props.busyKey === 'preset:select'}
        options={props.data.presets.map((preset) => ({
          value: preset.id,
          label: preset.name,
          action: preset.id === DEFAULT_PRESET_ID ? undefined : {
            ariaLabel: `删除预设 ${preset.name}`,
            disabled: props.busyKey === `preset:delete:${preset.id}`,
            icon: <Trash2 />,
            onClick: () => void props.runAction(`preset:delete:${preset.id}`, () => deleteShortcutPreset(preset.id)),
          },
        }))}
        onChange={(value) => void props.runAction('preset:select', () => selectShortcutPreset(value))}
      />
      <IconButton
        label="恢复默认"
        disabled={!activePreset || props.busyKey === `preset:reset:${activePreset.id}`}
        onClick={() => {
          if (!activePreset) return;
          void props.runAction(`preset:reset:${activePreset.id}`, () => resetShortcutPreset(activePreset.id));
        }}
      >
        <RotateCcw />
      </IconButton>
      <div className="popover-anchor" ref={createRef}>
        <Button size="sm" aria-expanded={creating} onClick={() => setCreating((value) => !value)}>
          <Plus aria-hidden="true" />
          新建预设
        </Button>
        {creating ? (
          <form
            className="popover popover--end popover--form"
            aria-label="新建预设"
            onSubmit={(event) => {
              event.preventDefault();
              create();
            }}
          >
            <label className="field-label" htmlFor="new-preset-name">预设名称</label>
            <TextInput
              id="new-preset-name"
              autoFocus
              value={props.newPresetName}
              placeholder="例如：Photoshop"
              onChange={(event) => props.setNewPresetName(event.target.value)}
            />
            <div className="popover__actions">
              <Button size="sm" tone="ghost" onClick={() => setCreating(false)}>取消</Button>
              <Button size="sm" tone="primary" type="submit" disabled={!props.newPresetName.trim() || props.busyKey === 'preset:create'}>创建</Button>
            </div>
          </form>
        ) : null}
      </div>
    </div>
  );
}

export function ShortcutsPage(props: {
  data: AppBootstrapDto;
  busyKey: string | null;
  runAction: RunAction;
  recordingTarget: RecordingTarget | null;
  setRecordingTarget: (value: RecordingTarget | null) => void;
}) {
  const radialBinding = props.data.effectiveBindings.find(
    (row) =>
      (row.id === 'gesture:two_pan' || row.id === 'gesture:three_pan') &&
      row.activeSpecialAction === 'radialMenu',
  );
  const sections = useBindingSections(props.data.effectiveBindings);

  return (
    <div className="page">
      <Section title="手势与按键" description="点击按键区域后按下组合键即可录入；平移手势可切换为径向菜单。">
        <Card className="binding-table">
          {sections.map((section) => (
            <div key={section.key} className="binding-table__row">
              <div className="binding-table__category">
                <h3>{section.title}</h3>
                {section.badge ? <Badge>{section.badge}</Badge> : null}
              </div>
              <div className="binding-table__cells">
                {section.rows.map((row) => (
                  <BindingCell
                    key={row.id}
                    group={section.title}
                    row={row}
                    busyKey={props.busyKey}
                    runAction={props.runAction}
                    recordingTarget={props.recordingTarget}
                    setRecordingTarget={props.setRecordingTarget}
                  />
                ))}
              </div>
            </div>
          ))}
        </Card>
      </Section>

      {radialBinding?.currentAction.kind === 'advanced' ? (
        <RadialMenuSection
          action={radialBinding.currentAction}
          busyKey={props.busyKey}
          runAction={props.runAction}
          recordingTarget={props.recordingTarget}
          setRecordingTarget={props.setRecordingTarget}
        />
      ) : null}
    </div>
  );
}

function RadialMenuSection(props: {
  action: Extract<ActionDto, { kind: 'advanced' }>;
  busyKey: string | null;
  runAction: RunAction;
  recordingTarget: RecordingTarget | null;
  setRecordingTarget: (value: RecordingTarget | null) => void;
}) {
  const [activeSlot, setActiveSlot] = useState<number | null>(null);
  const slotsRef = useRef<HTMLDivElement>(null);
  const orderedSlots = orderRadialSlots(props.action.radialOuterSlots);
  useDismiss(slotsRef, props.recordingTarget?.kind === 'radialOuter', () => props.setRecordingTarget(null));

  return (
    <Section
      title="径向菜单"
      description="由平移手势唤出。内环键位可拖动互换，外环 8 个方向可分别录入组合键。"
    >
      <Card className="radial">
        <RadialMenuVisual
          action={props.action}
          innerEnabled={props.action.radialInnerEnabled}
          activeSlot={activeSlot}
          onActiveSlotChange={setActiveSlot}
          innerBusy={props.busyKey === 'radial:inner'}
          onInnerSwap={(from, to) => {
            const payload = swapRadialInnerSlots(props.action.radialInnerSlots, from, to);
            void props.runAction('radial:inner', () => setRadialInnerBindings(payload));
          }}
        />
        <div className="radial__editor">
          <div className="radial__slots" aria-label="外环方向设置" ref={slotsRef}>
            {orderedSlots.map((slot) => {
              const busyKey = `radial:outer:${slot.index}`;
              const isRecording = props.recordingTarget?.kind === 'radialOuter' && props.recordingTarget.index === slot.index;
              return (
                <button
                  key={slot.index}
                  type="button"
                  className={cn('radial-slot', (activeSlot === slot.index || isRecording) && 'radial-slot--active', isRecording && 'radial-slot--recording')}
                  disabled={props.busyKey === busyKey}
                  onMouseEnter={() => setActiveSlot(slot.index)}
                  onMouseLeave={() => setActiveSlot(null)}
                  onFocus={() => setActiveSlot(slot.index)}
                  onBlur={() => setActiveSlot(null)}
                  onClick={() => props.setRecordingTarget(isRecording ? null : { kind: 'radialOuter', index: slot.index, busyKey, mode: 'multi' })}
                >
                  <ArrowUp className="radial-slot__arrow" style={{ transform: `rotate(${radialDirectionAngle(slot.index) + 90}deg)` }} aria-hidden="true" />
                  <span className="radial-slot__label">{radialDirectionLabel(slot.index)}</span>
                  <span className="key-row">
                    <KeyTokens recording={isRecording} keys={slot.keys} placeholder="未设置" />
                  </span>
                </button>
              );
            })}
          </div>
          <Row
            className="radial__inner-toggle"
            title="启用内环"
            description="关闭后触发径向菜单的平移手势将直接作用于外环。"
            control={(
              <Switch
                checked={props.action.radialInnerEnabled}
                disabled={props.busyKey === 'radial:inner-enabled'}
                ariaLabel="启用径向菜单内环"
                onChange={(enabled) => void props.runAction('radial:inner-enabled', () => setRadialInnerEnabled(enabled))}
              />
            )}
          />
        </div>
      </Card>
    </Section>
  );
}

function BindingCell(props: {
  group: string;
  row: BindingDto;
  busyKey: string | null;
  runAction: RunAction;
  recordingTarget: RecordingTarget | null;
  setRecordingTarget: (value: RecordingTarget | null) => void;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const busyKey = `binding:keys:${props.row.id}`;
  const canEditKeys = Boolean(props.row.editableKeys);
  const canOpenEditor = canEditKeys || props.row.specialActions.length > 0;
  const isRecording = props.recordingTarget?.kind === 'binding' && props.recordingTarget.bindingId === props.row.id;
  const keys = canEditKeys ? (props.row.editableKeys ?? []) : actionKeys(props.row.currentAction);
  const special = props.row.specialActions.find((option) => option.id === props.row.activeSpecialAction && option.id !== 'none');
  const label = bindingDisplayLabel(props.row);
  const current = [...keys, ...(special ? [special.label] : [])].join(' + ')
    || (canEditKeys ? '点击录入' : actionTitle(props.row.currentAction));
  useDismiss(rowRef, isRecording, () => props.setRecordingTarget(null));

  return (
    <div className="binding-cell popover-anchor" ref={rowRef}>
        <button
          type="button"
          className={cn('recorder', isRecording && 'recorder--active')}
          disabled={!canOpenEditor || props.busyKey === busyKey}
          aria-label={`${props.group} ${label}：${isRecording ? '正在录入，按下组合键' : current}`}
          onClick={() => props.setRecordingTarget(isRecording ? null : { kind: 'binding', bindingId: props.row.id, busyKey, mode: 'multi' })}
        >
          <span className="recorder__label">{label}</span>
          <span className="key-row">
            {isRecording || keys.length > 0 || special ? (
              <>
                <KeyTokens recording={isRecording} keys={keys} placeholder="" />
                {!isRecording && special ? <span className="recorder__special">{special.label}</span> : null}
              </>
            ) : (
              <span className="recorder__placeholder">{canEditKeys ? '点击录入' : actionTitle(props.row.currentAction)}</span>
            )}
          </span>
        </button>
        {isRecording ? (
          <div className="popover popover--end popover--menu" role="dialog" aria-label={`${props.group} ${label} 特殊动作`}>
            {props.row.specialActions.length > 0 ? (
              <>
                <div className="popover__label">特殊动作</div>
                {props.row.specialActions.map((option) => (
                  <button
                    key={option.id}
                    type="button"
                    className={cn('menu__item', option.id === props.row.activeSpecialAction && 'menu__item--selected')}
                    onClick={() => {
                      props.setRecordingTarget(null);
                      void props.runAction(`binding:special:${props.row.id}`, () => setBindingSpecialAction(props.row.id, option.id));
                    }}
                  >
                    <span className="menu__label">{option.label}</span>
                  </button>
                ))}
                <div className="menu__separator" role="separator" />
              </>
            ) : null}
            <button
              type="button"
              className="menu__item menu__item--danger"
              onClick={() => {
                props.setRecordingTarget(null);
                void props.runAction(busyKey, () => setBindingKeys(props.row.id, []));
              }}
            >
              <span className="menu__label">清空键盘按键</span>
            </button>
          </div>
        ) : null}
    </div>
  );
}

function KeyTokens(props: { recording: boolean; keys: string[]; placeholder: string }) {
  if (props.recording) return <span className="recorder__listening">按下组合键…</span>;
  if (props.keys.length === 0) return props.placeholder ? <span className="recorder__placeholder">{props.placeholder}</span> : null;
  return <>{props.keys.map((key, index) => <KeyToken key={`${index}:${key}`}>{key}</KeyToken>)}</>;
}

function useBindingSections(rows: BindingDto[]) {
  return useMemo(() => {
    const findBinding = (id: string) => rows.find((row) => row.id === id);
    const filterBindings = (ids: string[]) => ids.map(findBinding).filter((row): row is BindingDto => Boolean(row));
    const sections: Array<{ key: string; title: string; badge?: ReactNode; rows: BindingDto[] }> = [
      { key: 'pen', title: '笔', rows: filterBindings(['stylus:squeeze', 'stylus:double_tap']) },
      { key: 'tap', title: '点击', rows: filterBindings(['stylus:two_tap', 'stylus:three_tap', 'stylus:four_tap']) },
      { key: 'pan', title: '平移', rows: filterBindings(['gesture:two_pan', 'gesture:three_pan']) },
      { key: 'pinch', title: '捏合', rows: filterBindings(['gesture:two_pinch']) },
      { key: 'rotate', title: '旋转', rows: filterBindings(['gesture:two_rotate']) },
      { key: 'swipe', title: '速划', badge: '单指', rows: rows.filter((row) => row.id.startsWith('gesture:swipe:')) },
      { key: 'long-press', title: '长按', rows: rows.filter((row) => row.id.startsWith('gesture:long_press:')) },
    ];
    return sections.filter((section) => section.rows.length > 0);
  }, [rows]);
}

function swapRadialInnerSlots(
  slots: Extract<ActionDto, { kind: 'advanced' }>['radialInnerSlots'],
  from: RadialInnerSlotId,
  to: RadialInnerSlotId,
): RadialInnerBindingsPayload {
  const payload = Object.fromEntries(slots.map((slot) => [slot.slot, slot.key])) as RadialInnerBindingsPayload;
  const fromKey = payload[from];
  payload[from] = payload[to];
  payload[to] = fromKey;
  return payload;
}

function actionKeys(action: ActionDto) {
  switch (action.kind) {
    case 'holdKey':
    case 'triggerChord':
      return action.keys;
    case 'advanced':
      return [];
  }
}

function actionTitle(action: ActionDto) {
  switch (action.kind) {
    case 'holdKey':
      return '按住按键';
    case 'triggerChord':
      return '触发组合键';
    case 'advanced':
      return action.label;
  }
}

function bindingDisplayLabel(row: BindingDto) {
  if (row.id === 'stylus:squeeze') return '挤压';
  if (row.id === 'stylus:double_tap') return '笔双击';
  if (row.id === 'stylus:two_tap') return '双指';
  if (row.id === 'stylus:three_tap') return '三指';
  if (row.id === 'stylus:four_tap') return '四指';
  if (row.id === 'gesture:two_pan') return '双指';
  if (row.id === 'gesture:three_pan') return '三指';
  if (row.id === 'gesture:two_pinch') return '双指';
  if (row.id === 'gesture:two_rotate') return '双指';
  if (row.id === 'gesture:swipe:1:horizontal') return '横向';
  if (row.id === 'gesture:swipe:1:vertical') return '纵向';
  const longPress = row.id.match(/^gesture:long_press:(\d)$/);
  if (longPress) {
    const map: Record<string, string> = { '1': '一指', '2': '二指', '3': '三指', '4': '四指' };
    return map[longPress[1]] ?? longPress[1] + '指';
  }
  return row.label;
}
