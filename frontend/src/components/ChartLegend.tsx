import { type Ref, useEffect, useImperativeHandle, useRef, useState } from 'react'

export interface LegendHandle {
  /** Show the values at a row of the data (the cursor), or none. */
  at: (idx: number | null) => void
}

interface Props {
  ref?: Ref<LegendHandle>
  /** What the names are: a tag such as "city". */
  heading: string
  names: string[]
  /** Full labels, unique: the tooltip, and the key in `hidden`. */
  labels: string[]
  colors: string[]
  data: [number[], ...(number | null | undefined)[][]]
  hidden: ReadonlySet<string>
  onHidden: (hidden: ReadonlySet<string>) => void
  onHighlight: (i: number | null) => void
}

const value = (v: number | null | undefined) =>
  v == null ? '' : v.toLocaleString(undefined, { maximumFractionDigits: Math.abs(v) < 10 ? 3 : 1 })

/**
 * The lines of a chart as a list that scrolls by itself: click a name to hide
 * or show its line, "only" to see it alone, point at it to bring it out.
 */
export default function ChartLegend(p: Props) {
  const { ref, heading, names, labels, colors, data, hidden, onHidden, onHighlight } = p
  const [find, setFind] = useState('')
  const time = useRef<HTMLSpanElement>(null)
  const values = useRef<(HTMLSpanElement | null)[]>([])
  const wait = useRef<number | undefined>(undefined)
  useEffect(() => () => window.clearTimeout(wait.current), [])

  // The cursor moves many times a second: write the numbers straight into the page.
  useImperativeHandle(
    ref,
    () => ({
      at: (idx) => {
        const t = idx == null ? undefined : data[0][idx]
        if (time.current) time.current.textContent = t == null ? '' : new Date(t * 1000).toLocaleString()
        values.current.forEach((el, i) => {
          if (el) el.textContent = idx == null ? '' : value(data[i + 1]?.[idx])
        })
      },
    }),
    [data],
  )

  // A short wait, so passing over the list does not redraw a big chart for every row.
  const point = (i: number | null) => {
    window.clearTimeout(wait.current)
    wait.current = window.setTimeout(() => onHighlight(i), 120)
  }
  const toggle = (label: string) => {
    const next = new Set(hidden)
    if (!next.delete(label)) next.add(label)
    onHidden(next)
  }
  const many = names.length > 1
  const shown = labels.filter((l) => !hidden.has(l)).length
  const needle = names.length > 12 ? find.trim().toLowerCase() : ''

  return (
    <div className="kx-legend" role="group" aria-label="Lines on the chart">
      <div className="kx-legend-head">
        {many && (
          <>
            <span className="kx-q-hint fw-bold text-truncate" title={heading}>
              {heading}
            </span>
            <span className="kx-q-hint text-nowrap">
              {shown === names.length ? names.length : `${shown} of ${names.length}`}
            </span>
            <span className="kx-legend-links">
              {shown > 0 && (
                <button type="button" className="kx-legend-link" onClick={() => onHidden(new Set(labels))}>
                  Hide all
                </button>
              )}
              {shown < names.length && (
                <button type="button" className="kx-legend-link" onClick={() => onHidden(new Set())}>
                  Show all
                </button>
              )}
            </span>
          </>
        )}
        <span ref={time} className="kx-legend-time kx-q-hint" />
      </div>
      {names.length > 12 && (
        <input
          type="search"
          className="form-control form-control-sm kx-legend-find"
          placeholder="Find a line"
          aria-label="Find a line"
          value={find}
          onChange={(e) => setFind(e.target.value)}
        />
      )}
      <ul className="kx-legend-list" onMouseLeave={() => point(null)}>
        {names.map((name, i) => {
          const label = labels[i]
          const on = !hidden.has(label)
          if (needle && !name.toLowerCase().includes(needle)) return null
          return (
            <li key={label} className={on ? '' : 'off'} onMouseEnter={() => point(on ? i : null)}>
              <button type="button" className="kx-legend-item" aria-pressed={on} title={label} onClick={() => toggle(label)}>
                <span className="kx-legend-mark" style={{ background: colors[i] }} aria-hidden="true" />
                <span className="text-truncate">{name}</span>
              </button>
              {many && (
                <button
                  type="button"
                  className="kx-legend-link only"
                  aria-label={`Show only ${name}`}
                  onClick={() => onHidden(new Set(labels.filter((l) => l !== label)))}
                >
                  only
                </button>
              )}
              <span
                ref={(el) => {
                  values.current[i] = el
                }}
                className="kx-legend-val"
              />
            </li>
          )
        })}
      </ul>
    </div>
  )
}
