// A themed single select that replaces the browser's own <select>, whose
// option list the browser draws in its own style. Written like
// react-bootstrap's Form.Select (children are <option>s, onChange gets an
// event-like object with target.value), so pages swap one for the other.

import { IconCheck, IconChevronDown } from '@tabler/icons-react'
import {
  Children,
  Fragment,
  isValidElement,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import { createPortal } from 'react-dom'
import FormContext from 'react-bootstrap/FormContext'

interface Opt {
  value: string
  label: string
  disabled: boolean
  /** Label of the <optgroup> it is in. */
  group?: string
}

function textOf(n: ReactNode): string {
  if (n === null || n === undefined || typeof n === 'boolean') return ''
  if (typeof n === 'string' || typeof n === 'number') return String(n)
  if (Array.isArray(n)) return n.map(textOf).join('')
  if (isValidElement<{ children?: ReactNode }>(n)) return textOf(n.props.children)
  return ''
}

/** The <option>s among `children`, through arrays and fragments. */
function optionsOf(children: ReactNode, group?: string): Opt[] {
  const out: Opt[] = []
  Children.forEach(children, (c) => {
    if (!isValidElement<{ value?: string | number; children?: ReactNode; disabled?: boolean; label?: string }>(c))
      return
    if (c.type === Fragment) {
      out.push(...optionsOf(c.props.children, group))
    } else if (c.type === 'option') {
      const label = textOf(c.props.children)
      const value = c.props.value === undefined ? label : String(c.props.value)
      out.push({ value, label, disabled: !!c.props.disabled, group })
    } else if (c.type === 'optgroup') {
      out.push(...optionsOf(c.props.children, c.props.label))
    }
  })
  return out
}

export interface SelectProps {
  value?: string | number
  onChange?: (e: { target: { value: string } }) => void
  children?: ReactNode
  id?: string
  disabled?: boolean
  required?: boolean
  size?: 'sm' | 'lg'
  className?: string
  style?: CSSProperties
  'aria-label'?: string
  title?: string
}

export function Select({
  value,
  onChange,
  children,
  id,
  disabled,
  size,
  className = '',
  style,
  title,
  'aria-label': ariaLabel,
}: SelectProps) {
  // Inside a Form.Group, take its controlId so its Form.Label points here.
  const { controlId } = useContext(FormContext)
  const options = useMemo(() => optionsOf(children), [children])
  const current = String(value ?? '')
  const selected = options.findIndex((o) => o.value === current)
  const [open, setOpen] = useState(false)
  const [active, setActive] = useState(0)
  const [pos, setPos] = useState<{ left: number; top: number; width: number; up: boolean } | null>(null)
  const button = useRef<HTMLButtonElement>(null)
  const menu = useRef<HTMLDivElement>(null)
  const typed = useRef({ text: '', at: 0 })
  const listId = useId()

  const place = useCallback(() => {
    const r = button.current?.getBoundingClientRect()
    if (!r) return
    const below = window.innerHeight - r.bottom
    const up = below < 240 && r.top > below
    setPos({ left: r.left, top: up ? r.top - 6 : r.bottom + 6, width: r.width, up })
  }, [])

  const show = () => {
    if (disabled) return
    place()
    setActive(selected >= 0 ? selected : 0)
    setOpen(true)
  }
  const close = () => setOpen(false)
  const pick = (i: number) => {
    const o = options[i]
    if (!o || o.disabled) return
    if (o.value !== current) onChange?.({ target: { value: o.value } })
    close()
    button.current?.focus()
  }

  useLayoutEffect(() => {
    if (open) menu.current?.querySelector<HTMLElement>(`[data-i="${active}"]`)?.scrollIntoView({ block: 'nearest' })
  }, [open, active])

  useEffect(() => {
    if (!open) return
    const outside = (e: MouseEvent) => {
      const t = e.target as Node
      if (!button.current?.contains(t) && !menu.current?.contains(t)) close()
    }
    // Scrolling anything but the list itself moves the button away: close.
    const scroll = (e: Event) => {
      if (!menu.current?.contains(e.target as Node)) close()
    }
    document.addEventListener('mousedown', outside)
    window.addEventListener('scroll', scroll, true)
    window.addEventListener('resize', close)
    return () => {
      document.removeEventListener('mousedown', outside)
      window.removeEventListener('scroll', scroll, true)
      window.removeEventListener('resize', close)
    }
  }, [open])

  const step = (from: number, dir: 1 | -1) => {
    const n = options.length
    for (let k = 1; k <= n; k++) {
      const i = (from + dir * k + n) % n
      if (!options[i].disabled) return i
    }
    return from
  }

  const key = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      if (!open) return show()
      setActive((a) => step(a, e.key === 'ArrowDown' ? 1 : -1))
    } else if (e.key === 'Home' || e.key === 'End') {
      if (!open) return
      e.preventDefault()
      setActive(e.key === 'Home' ? step(-1, 1) : step(options.length, -1))
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      if (open) pick(active)
      else show()
    } else if (e.key === 'Escape') {
      if (open) {
        e.preventDefault()
        close()
      }
    } else if (e.key === 'Tab') {
      close()
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // Type to jump to the first option starting with what was typed.
      const now = Date.now()
      typed.current = { text: (now - typed.current.at < 700 ? typed.current.text : '') + e.key.toLowerCase(), at: now }
      const i = options.findIndex((o) => !o.disabled && o.label.toLowerCase().startsWith(typed.current.text))
      if (i >= 0) {
        if (open) setActive(i)
        else if (options[i].value !== current) onChange?.({ target: { value: options[i].value } })
      }
    }
  }

  return (
    <>
      <button
        ref={button}
        type="button"
        id={id ?? controlId}
        className={`kx-select${size ? ` kx-select-${size}` : ''}${open ? ' open' : ''} ${className}`}
        style={style}
        title={title}
        disabled={disabled}
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-label={ariaLabel}
        onClick={() => (open ? close() : show())}
        onKeyDown={key}
      >
        <span className="kx-select-text">{selected >= 0 ? options[selected].label : ' '}</span>
        <IconChevronDown size={15} className="kx-select-caret" aria-hidden="true" />
      </button>
      {open &&
        pos &&
        createPortal(
          <div
            ref={menu}
            id={listId}
            role="listbox"
            className="kx-combo-menu kx-select-menu"
            style={{
              left: pos.left,
              width: Math.max(pos.width, 160),
              ...(pos.up ? { bottom: window.innerHeight - pos.top } : { top: pos.top }),
            }}
          >
            {options.map((o, i) => (
              <Fragment key={`${o.value}\u0000${i}`}>
                {o.group && o.group !== options[i - 1]?.group && (
                  <div className="kx-select-group" role="presentation">
                    {o.group}
                  </div>
                )}
              <div
                data-i={i}
                role="option"
                aria-selected={i === selected}
                aria-disabled={o.disabled || undefined}
                className={`kx-combo-item${i === active ? ' active' : ''}${o.disabled ? ' disabled' : ''}`}
                onMouseDown={(e) => {
                  e.preventDefault()
                  pick(i)
                }}
                onMouseEnter={() => !o.disabled && setActive(i)}
              >
                <span className="kx-combo-check">{i === selected && <IconCheck size={14} />}</span>
                <span className="text-truncate">{o.label}</span>
              </div>
              </Fragment>
            ))}
          </div>,
          document.body,
        )}
    </>
  )
}

export default Select
