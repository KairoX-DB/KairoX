import { IconCheck, IconChevronDown, IconX } from '@tabler/icons-react'
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'

export interface Option {
  value: string
  label?: string
  /** Shown under the label, smaller. */
  hint?: string
  /** Not shown, but typing them finds the option. */
  keywords?: string
}

const asOptions = (o: (string | Option)[]): Option[] => o.map((x) => (typeof x === 'string' ? { value: x } : x))
const text = (o: Option) => o.label ?? o.value
/** Most options shown at once; typing narrows the list. */
const LIMIT = 200

function useOutside(ref: React.RefObject<HTMLElement | null>, onOutside: () => void) {
  useEffect(() => {
    const h = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onOutside()
    }
    document.addEventListener('mousedown', h)
    return () => document.removeEventListener('mousedown', h)
  }, [ref, onOutside])
}

function List({
  id,
  options,
  active,
  isSelected,
  onPick,
  onHover,
  empty,
}: {
  id: string
  options: Option[]
  active: number
  isSelected: (v: string) => boolean
  onPick: (v: string) => void
  onHover: (i: number) => void
  empty: ReactNode
}) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>(`[data-i="${active}"]`)?.scrollIntoView({ block: 'nearest' })
  }, [active])
  return (
    <div className="kx-combo-menu" role="listbox" id={id} ref={ref}>
      {options.length === 0 && <div className="kx-combo-empty">{empty}</div>}
      {options.slice(0, LIMIT).map((o, i) => (
        <div
          key={o.value}
          data-i={i}
          role="option"
          aria-selected={isSelected(o.value)}
          className={`kx-combo-item${i === active ? ' active' : ''}`}
          onMouseDown={(e) => {
            e.preventDefault()
            onPick(o.value)
          }}
          onMouseEnter={() => onHover(i)}
        >
          <span className="kx-combo-check">{isSelected(o.value) && <IconCheck size={14} />}</span>
          <span className="text-truncate">
            {text(o)}
            {o.hint && <span className="kx-combo-hint">{o.hint}</span>}
          </span>
        </div>
      ))}
      {options.length > LIMIT && <div className="kx-combo-empty">{options.length - LIMIT} more: keep typing</div>}
    </div>
  )
}

/** Options that match: those with the text as a whole word first (at the start, then elsewhere), then those that start with it, then the rest. */
export function filterOptions(options: Option[], filter: string): Option[] {
  const f = filter.trim().toLowerCase()
  if (!f) return options
  const found: Option[][] = [[], [], [], []]
  for (const o of options) {
    const all = `${text(o)} ${o.hint ?? ''} ${o.keywords ?? ''}`.toLowerCase()
    if (!all.includes(f)) continue
    const starts = all.startsWith(f)
    const word = all.split(/[^\p{L}\p{N}]+/u).includes(f)
    found[word ? (starts ? 0 : 1) : starts ? 2 : 3].push(o)
  }
  return found.flat()
}

function useFilter(options: Option[], filter: string) {
  return useMemo(() => filterOptions(options, filter), [options, filter])
}

/**
 * A searchable single select. With `free`, whatever is typed is the value
 * (the options are suggestions), as for metric names.
 */
export function Combobox({
  value,
  onChange,
  options: raw,
  placeholder,
  free = false,
  ariaLabel,
  size = 'sm',
  onOpen,
}: {
  value: string
  onChange: (v: string) => void
  options: (string | Option)[]
  placeholder?: string
  free?: boolean
  ariaLabel?: string
  size?: 'sm' | 'md'
  onOpen?: () => void
}) {
  const options = useMemo(() => asOptions(raw), [raw])
  const [open, setOpen] = useState(false)
  const [filter, setFilter] = useState('')
  const [active, setActive] = useState(0)
  const box = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const id = useId()
  useOutside(box, () => setOpen(false))
  const shown = useFilter(options, filter)
  const current = options.find((o) => o.value === value)

  const show = () => {
    if (!open) onOpen?.()
    setOpen(true)
    setFilter(free ? value : '')
    setActive(0)
  }
  const pick = (v: string) => {
    onChange(v)
    setOpen(false)
    input.current?.blur()
  }
  const key = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      if (!open) return show()
      const n = Math.min(shown.length, LIMIT)
      setActive((a) => (n ? (a + (e.key === 'ArrowDown' ? 1 : n - 1)) % n : 0))
    } else if (e.key === 'Enter' && open && !(e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      if (shown[active]) pick(shown[active].value)
      else if (free) pick(filter.trim())
    } else if (e.key === 'Escape') {
      setOpen(false)
    } else if (e.key === 'Tab') {
      setOpen(false)
    }
  }

  return (
    <div className={`kx-combo${open ? ' open' : ''}`} ref={box}>
      <input
        ref={input}
        className={`form-control kx-combo-input${size === 'md' ? ' md' : ''}`}
        role="combobox"
        aria-expanded={open}
        aria-controls={id}
        aria-label={ariaLabel}
        placeholder={placeholder}
        value={open ? filter : current ? text(current) : value}
        onFocus={show}
        onClick={() => !open && show()}
        onChange={(e) => {
          setFilter(e.target.value)
          setActive(0)
          if (free) onChange(e.target.value)
          if (!open) setOpen(true)
        }}
        onKeyDown={key}
        autoComplete="off"
        spellCheck={false}
      />
      <IconChevronDown size={14} className="kx-combo-caret" />
      {open && (
        <List
          id={id}
          options={shown}
          active={active}
          isSelected={(v) => v === value}
          onPick={pick}
          onHover={setActive}
          empty={free && filter.trim() ? `Use "${filter.trim()}"` : 'No matches'}
        />
      )}
    </div>
  )
}

/** A searchable multi select with chips; nothing chosen means "any". */
export function MultiCombobox({
  values,
  onChange,
  options: raw,
  placeholder = 'any',
  ariaLabel,
}: {
  values: string[]
  onChange: (v: string[]) => void
  options: (string | Option)[]
  placeholder?: string
  ariaLabel?: string
}) {
  const options = useMemo(() => asOptions(raw), [raw])
  const [open, setOpen] = useState(false)
  const [filter, setFilter] = useState('')
  const [active, setActive] = useState(0)
  const box = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const id = useId()
  useOutside(box, () => setOpen(false))
  const shown = useFilter(options, filter)
  const toggle = (v: string) => {
    onChange(values.includes(v) ? values.filter((x) => x !== v) : [...values, v])
    setFilter('')
  }
  const key = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      setOpen(true)
      const n = Math.min(shown.length, LIMIT)
      setActive((a) => (n ? (a + (e.key === 'ArrowDown' ? 1 : n - 1)) % n : 0))
    } else if (e.key === 'Enter' && open && !(e.ctrlKey || e.metaKey)) {
      e.preventDefault()
      if (shown[active]) toggle(shown[active].value)
    } else if (e.key === 'Backspace' && !filter && values.length) {
      onChange(values.slice(0, -1))
    } else if (e.key === 'Escape' || e.key === 'Tab') {
      setOpen(false)
    }
  }

  return (
    <div className={`kx-combo kx-multi${open ? ' open' : ''}`} ref={box} onClick={() => input.current?.focus()}>
      <div className="form-control kx-multi-box">
        {values.map((v) => (
          <span key={v} className="kx-tagchip">
            {v}
            <button
              type="button"
              aria-label={`Remove ${v}`}
              onMouseDown={(e) => {
                e.preventDefault()
                e.stopPropagation()
                toggle(v)
              }}
            >
              <IconX size={11} />
            </button>
          </span>
        ))}
        <input
          ref={input}
          className="kx-multi-input"
          role="combobox"
          aria-expanded={open}
          aria-controls={id}
          aria-label={ariaLabel}
          placeholder={values.length ? '' : placeholder}
          value={filter}
          onFocus={() => {
            setOpen(true)
            setActive(0)
          }}
          onChange={(e) => {
            setFilter(e.target.value)
            setActive(0)
            setOpen(true)
          }}
          onKeyDown={key}
          autoComplete="off"
          spellCheck={false}
        />
      </div>
      {open && (
        <List
          id={id}
          options={shown}
          active={active}
          isSelected={(v) => values.includes(v)}
          onPick={toggle}
          onHover={setActive}
          empty="No matches"
        />
      )}
    </div>
  )
}
