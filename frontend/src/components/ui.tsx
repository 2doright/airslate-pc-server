import { useEffect, useMemo, useRef, useState, type ButtonHTMLAttributes, type ComponentProps, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from 'react';
import { Check, ChevronDown } from 'lucide-react';
import { cn } from '../lib/cn';

type Tone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger';

/** Closes a floating element when the pointer goes down outside `ref` or Escape is pressed. */
export function useDismiss(ref: RefObject<HTMLElement | null>, open: boolean, onDismiss: () => void) {
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!ref.current?.contains(event.target as Node)) onDismiss();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onDismiss();
    };
    window.addEventListener('pointerdown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [ref, open, onDismiss]);
}

const RADIO_STEPS: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/**
 * Arrow-key handling for a `role="radiogroup"`: moves to the previous or next radio, selects it,
 * and focuses it. Pair with `tabIndex` 0 on the checked radio and -1 on the rest. A busy group is
 * marked `aria-disabled` rather than natively disabled so the focused radio keeps focus.
 */
export function onRadioGroupKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
  const step = RADIO_STEPS[event.key];
  if (step === undefined) return;
  event.preventDefault();
  if (event.currentTarget.getAttribute('aria-disabled') === 'true') return;
  const radios = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="radio"]')];
  const current = radios.indexOf(document.activeElement as HTMLButtonElement);
  if (current === -1) return;
  const next = radios[(current + step + radios.length) % radios.length];
  next.focus();
  next.click();
}

export function Button(props: ButtonHTMLAttributes<HTMLButtonElement> & { tone?: 'primary' | 'secondary' | 'ghost' | 'danger'; size?: 'sm' | 'md' }) {
  const { tone = 'secondary', size = 'md', className, type = 'button', ...rest } = props;
  return <button type={type} className={cn('btn', `btn--${tone}`, size === 'sm' && 'btn--sm', className)} {...rest} />;
}

export function IconButton(props: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; active?: boolean }) {
  const { label, active, className, type = 'button', ...rest } = props;
  return <button type={type} className={cn('icon-btn', active && 'icon-btn--active', className)} aria-label={label} title={label} {...rest} />;
}

export function Switch(props: {
  checked: boolean;
  disabled?: boolean;
  size?: 'sm' | 'md';
  ariaLabel?: string;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.checked}
      aria-label={props.ariaLabel}
      disabled={props.disabled}
      className={cn('switch', props.size === 'sm' && 'switch--sm')}
      onClick={() => props.onChange(!props.checked)}
    >
      <span className="switch__thumb" />
    </button>
  );
}

export function TextInput(props: ComponentProps<'input'>) {
  return <input {...props} className={cn('input', props.className)} />;
}

export function Segmented<T extends string | number>(props: {
  value: T | null;
  options: ReadonlyArray<{ value: T; label: string }>;
  disabled?: boolean;
  ariaLabel: string;
  onChange: (value: T) => void;
}) {
  return (
    <div className="segmented" role="radiogroup" aria-label={props.ariaLabel} aria-disabled={props.disabled} onKeyDown={onRadioGroupKeyDown}>
      {props.options.map((option) => {
        const selected = option.value === props.value;
        return (
          <button
            key={String(option.value)}
            type="button"
            role="radio"
            aria-checked={selected}
            tabIndex={selected || (props.value === null && option === props.options[0]) ? 0 : -1}
            className={cn('segmented__item', selected && 'segmented__item--selected')}
            onClick={() => {
              if (!selected && !props.disabled) props.onChange(option.value);
            }}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}

export function SelectField(props: {
  value: string;
  options: Array<{
    value: string;
    label: string;
    action?: {
      ariaLabel: string;
      disabled?: boolean;
      icon: ReactNode;
      onClick: () => void;
    };
  }>;
  disabled?: boolean;
  className?: string;
  ariaLabel?: string;
  onChange: (value: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const selectedOption = useMemo(() => props.options.find((option) => option.value === props.value), [props.options, props.value]);
  useDismiss(rootRef, open, () => setOpen(false));

  return (
    <div ref={rootRef} className={cn('select', props.className)}>
      <button
        type="button"
        className="select__trigger"
        disabled={props.disabled}
        aria-label={props.ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="select__value">{selectedOption?.label ?? '请选择'}</span>
        <ChevronDown className="select__chevron" aria-hidden="true" />
      </button>
      {open ? (
        <div className="menu select__menu" role="listbox" aria-label={props.ariaLabel}>
          {props.options.map((option) => {
            const selected = option.value === props.value;
            const action = option.action;
            return (
              <div key={option.value} className="menu__row">
                <button
                  type="button"
                  role="option"
                  aria-selected={selected}
                  className={cn('menu__item', selected && 'menu__item--selected')}
                  onClick={() => {
                    props.onChange(option.value);
                    setOpen(false);
                  }}
                >
                  <span className="menu__check" aria-hidden="true">{selected ? <Check /> : null}</span>
                  <span className="menu__label">{option.label}</span>
                </button>
                {action ? (
                  <button
                    type="button"
                    className="menu__action"
                    aria-label={action.ariaLabel}
                    title={action.ariaLabel}
                    disabled={action.disabled}
                    onClick={(event) => {
                      event.stopPropagation();
                      setOpen(false);
                      action.onClick();
                    }}
                  >
                    {action.icon}
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

export function Badge(props: { children: ReactNode; tone?: Tone }) {
  return <span className={cn('badge', `badge--${props.tone ?? 'neutral'}`)}>{props.children}</span>;
}

export function StatusDot(props: { tone: Tone; pulse?: boolean }) {
  return <span className={cn('status-dot', `status-dot--${props.tone}`, props.pulse && 'status-dot--pulse')} aria-hidden="true" />;
}

export function KeyToken(props: { children: ReactNode }) {
  return <kbd className="kbd">{props.children}</kbd>;
}

export function Card(props: { children: ReactNode; className?: string }) {
  return <div className={cn('card', props.className)}>{props.children}</div>;
}

export function Section(props: { title: ReactNode; description?: ReactNode; action?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cn('section', props.className)}>
      <header className="section__header">
        <div className="section__heading">
          <h2 className="section__title">{props.title}</h2>
          {props.description ? <p className="section__description">{props.description}</p> : null}
        </div>
        {props.action ? <div className="section__action">{props.action}</div> : null}
      </header>
      {props.children}
    </section>
  );
}

/** A labelled setting inside a grouped card; the control sits on the trailing edge. */
export function Row(props: {
  title: ReactNode;
  description?: ReactNode;
  note?: ReactNode;
  htmlFor?: string;
  control?: ReactNode;
  children?: ReactNode;
  disabled?: boolean;
  className?: string;
}) {
  const Title = props.htmlFor ? 'label' : 'div';
  return (
    <div className={cn('row', props.disabled && 'row--disabled', props.className)}>
      <div className="row__body">
        <Title className="row__title" {...(props.htmlFor ? { htmlFor: props.htmlFor } : {})}>{props.title}</Title>
        {props.description ? <p className="row__description">{props.description}</p> : null}
        {props.note ? <p className="row__note">{props.note}</p> : null}
        {props.children}
      </div>
      {props.control ? <div className="row__control">{props.control}</div> : null}
    </div>
  );
}

export function Spinner() {
  return <span className="spinner" aria-hidden="true" />;
}
