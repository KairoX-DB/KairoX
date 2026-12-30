import { useCallback, useEffect, useMemo, useRef } from 'react'
import uPlot from 'uplot'
import 'uplot/dist/uPlot.min.css'
import { palette, seriesColor, useThemeName } from '../theme.ts'
import ChartLegend, { type LegendHandle } from './ChartLegend.tsx'

export interface SeriesStyle {
  label: string
  color?: string
  /** Fill under the line, fading down. */
  area?: boolean
  dash?: boolean
  /** Plot against the right-hand axis. */
  right?: boolean
  /** Dots only, no line (e.g. the values a rule keeps). */
  dots?: boolean
}

export interface TimeChartProps {
  /** uPlot's aligned data: x in seconds, then one array per series. */
  data: [number[], ...(number | null | undefined)[][]]
  series: SeriesStyle[]
  /** Format y-axis ticks (left, right). */
  format?: [(v: number) => string, ((v: number) => string)?]
  legend?: boolean
  /**
   * A list of the lines in place of the plain legend, for charts that can have
   * many: beside the plot from 7 lines on, else below it. One name per series.
   */
  list?: { heading: string; names: string[] }
  /** With `list`: labels of the lines that are hidden, kept by the page. */
  hidden?: ReadonlySet<string>
  onHidden?: (hidden: ReadonlySet<string>) => void
  /** Annotations: a line at `start` or a band to `end` (seconds), labelled. */
  marks?: Mark[]
  /** A click on an event of `marks`: its place in the list. */
  onMark?: (i: number) => void
  /** Fit the y axis to the data instead of starting at 0. */
  fitY?: boolean
}

const NONE: ReadonlySet<string> = new Set()

export interface Mark {
  start: number
  end?: number
  label: string
  /** Something that happened, by itself: drawn in colour, with `detail` under the cursor. */
  event?: { detail: string }
}

/** Cursor and event this close belong together, in pixels. */
const NEAR = 7
const EVENT_ROWS = 3

/** Draw annotation lines and bands over the plot area. */
function drawMarks(u: uPlot, all: Mark[], color: string, eventColor: string, back: string) {
  const marks = all.filter((m) => !m.event)

  const ctx = u.ctx
  const { left, top, width, height } = u.bbox
  ctx.save()
  // uPlot leaves it as its last axis needed it.
  ctx.textAlign = 'left'
  ctx.textBaseline = 'alphabetic'
  ctx.beginPath()
  ctx.rect(left, top, width, height)
  ctx.clip()
  ctx.font = `${11 * devicePixelRatio}px Inter Variable, Inter, sans-serif`
  for (const m of marks) {
    const x0 = u.valToPos(m.start, 'x', true)
    const x1 = m.end != null ? u.valToPos(m.end, 'x', true) : x0
    if (x1 > x0) {
      ctx.fillStyle = `${color}1f`
      ctx.fillRect(x0, top, x1 - x0, height)
    }
    ctx.strokeStyle = color
    ctx.setLineDash([4 * devicePixelRatio, 3 * devicePixelRatio])
    ctx.lineWidth = devicePixelRatio
    ctx.beginPath()
    ctx.moveTo(x0, top)
    ctx.lineTo(x0, top + height)
    ctx.stroke()
    ctx.fillStyle = color
    ctx.fillText(m.label.length > 40 ? `${m.label.slice(0, 39)}…` : m.label, x0 + 4 * devicePixelRatio, top + 12 * devicePixelRatio)
  }
  drawEvents(u, all.filter((m) => m.event), eventColor, back, marks.length ? 1 : 0)
  ctx.restore()
}

/** A line and a flag per event. Its words go in the first free row; without one, the cursor shows them. */
function drawEvents(u: uPlot, events: Mark[], color: string, back: string, skipRows: number) {
  const ctx = u.ctx
  const px = devicePixelRatio
  const { left, top, width, height } = u.bbox
  const free = Array<number>(EVENT_ROWS).fill(-Infinity)
  ctx.lineWidth = px
  ctx.setLineDash([])
  ctx.strokeStyle = color
  ctx.fillStyle = color
  const words: [string, number, number][] = []
  for (const m of [...events].sort((a, b) => a.start - b.start)) {
    const x = Math.round(u.valToPos(m.start, 'x', true))
    if (x < left || x > left + width) continue
    ctx.globalAlpha = events.length > 60 ? 0.25 : 0.55
    ctx.beginPath()
    ctx.moveTo(x, top)
    ctx.lineTo(x, top + height)
    ctx.stroke()
    ctx.globalAlpha = 1
    ctx.beginPath()
    ctx.moveTo(x - 4 * px, top)
    ctx.lineTo(x + 4 * px, top)
    ctx.lineTo(x, top + 6 * px)
    ctx.fill()
    const text = m.label.length > 32 ? `${m.label.slice(0, 31)}…` : m.label
    const end = x + ctx.measureText(text).width + 12 * px
    const row = free.findIndex((x0) => x0 <= x)
    if (row < 0 || end > left + width) continue
    free[row] = end
    words.push([text, x + 6 * px, top + (17 + (row + skipRows) * 18) * px])
  }
  // Over all lines, on a plate, so that each can be read.
  for (const [text, x, y] of words) {
    ctx.fillStyle = back
    ctx.beginPath()
    ctx.roundRect(x - 3 * px, y - 12 * px, ctx.measureText(text).width + 6 * px, 16 * px, 4 * px)
    ctx.fill()
    ctx.fillStyle = color
    ctx.fillText(text, x, y)
  }
}

/** The events under the cursor, in words. */
function eventTip(marks: Mark[], onMark?: (i: number) => void) {
  const el = document.createElement('div')
  el.className = 'kx-event-tip'
  el.hidden = true
  /** Places in `marks` near the cursor, the closest first. */
  const near = (u: uPlot) => {
    const at = u.cursor.left ?? -1
    if (at < 0) return []
    return marks
      .map((m, i) => ({ i, far: m.event ? Math.abs(u.valToPos(m.start, 'x') - at) : Infinity }))
      .filter((m) => m.far <= NEAR)
      .sort((a, b) => a.far - b.far)
      .map((m) => m.i)
  }
  return {
    init: (u: uPlot) => {
      u.over.appendChild(el)
      let down = 0
      u.over.addEventListener('mousedown', (e) => (down = e.clientX))
      u.over.addEventListener('click', (e) => {
        // The end of a zoom is a click too.
        const [i] = Math.abs(e.clientX - down) < 4 ? near(u) : []
        if (i !== undefined) onMark?.(i)
      })
    },
    move: (u: uPlot) => {
      const found = near(u)
      el.hidden = !found.length
      u.over.style.cursor = found.length && onMark ? 'pointer' : ''
      if (!found.length) return
      const m = marks[found[0]]
      const line = (text: string, tag = 'div') => {
        const d = document.createElement(tag)
        d.textContent = text
        return d
      }
      el.replaceChildren(line(m.label, 'strong'), line(m.event?.detail ?? ''))
      if (found.length > 1) el.append(line(`and ${found.length - 1} more here`))
      const x = u.valToPos(m.start, 'x')
      const w = el.offsetWidth
      el.style.left = `${x + 12 + w > u.over.clientWidth ? Math.max(0, x - 12 - w) : x + 12}px`
    },
  }
}

const short = (v: number) => {
  const a = Math.abs(v)
  if (a >= 1e9) return `${+(v / 1e9).toFixed(1)}B`
  if (a >= 1e6) return `${+(v / 1e6).toFixed(1)}M`
  if (a >= 1e3) return `${+(v / 1e3).toFixed(1)}k`
  return `${+v.toFixed(a < 10 ? 2 : 1)}`
}

function fade(color: string, u: uPlot) {
  // uPlot asks for the fill once before it has laid out the plot area.
  if (!Number.isFinite(u.bbox?.top) || !Number.isFinite(u.bbox?.height)) return `${color}33`
  const ctx = u.ctx
  const g = ctx.createLinearGradient(0, u.bbox.top, 0, u.bbox.top + u.bbox.height)
  g.addColorStop(0, `${color}73`)
  g.addColorStop(1, `${color}00`)
  return g
}

/** A label at the foot of the cursor line with the time of the values shown. */
function cursorTime() {
  const el = document.createElement('div')
  el.className = 'kx-cursor-time'
  el.hidden = true
  return {
    init: (u: uPlot) => u.over.appendChild(el),
    move: (u: uPlot) => {
      const { idx, left = -1 } = u.cursor
      const t = idx == null || left < 0 ? undefined : u.data[0][idx]
      el.hidden = t == null
      if (t == null) return
      el.textContent = new Date(t * 1000).toLocaleString()
      // Centred on the reading, and kept inside the plot at both ends.
      const max = u.over.clientWidth - el.offsetWidth
      el.style.left = `${Math.max(0, Math.min(max, u.valToPos(t, 'x') - el.offsetWidth / 2))}px`
    },
  }
}

/** Line chart that fills its container (width and height) and follows the theme. */
export default function TimeChart(props: TimeChartProps) {
  const { data, series, format, legend = true, list, hidden = NONE, onHidden, marks, onMark, fitY } = props
  const ref = useRef<HTMLDivElement>(null)
  const theme = useThemeName()
  const plotRef = useRef<uPlot | null>(null)
  const legendRef = useRef<LegendHandle>(null)
  const listed = !!list
  const onMarkRef = useRef(onMark)
  useEffect(() => {
    onMarkRef.current = onMark
  })
  const colors = useMemo(() => series.map((s, i) => s.color ?? seriesColor(theme, i)), [series, theme])

  useEffect(() => {
    const el = ref.current
    if (!el) return
    const p = palette(theme)
    const left = format?.[0] ?? short
    const right = format?.[1] ?? short
    const hasRight = series.some((s) => s.right)
    // Whole pixels only: uPlot scales the font for sharp screens and misreads a fraction, making the text tiny.
    const axis = (side: 1 | 3, fmt: (v: number) => string, scale: string): uPlot.Axis => ({
      scale,
      side,
      stroke: p.axis,
      grid: { stroke: p.grid, width: 1, show: side === 3 },
      ticks: { show: false },
      font: '12px Inter Variable, Inter, sans-serif',
      size: 54,
      values: (_u, vals) => vals.map((v) => (v == null ? '' : fmt(v))),
    })
    const many = data[0].length
    const time = cursorTime()
    const tip = marks?.some((m) => m.event) ? eventTip(marks, (i) => onMarkRef.current?.(i)) : null
    const opts: uPlot.Options = {
      width: Math.max(100, el.clientWidth),
      height: Math.max(120, el.clientHeight),
      series: [
        {},
        ...series.map((s, i) => {
          const color = colors[i]
          return {
            label: s.label,
            stroke: color,
            width: 2.2,
            dash: s.dash ? [6, 4] : undefined,
            fill: s.area ? (u: uPlot) => fade(color, u) : undefined,
            scale: s.right ? 'y2' : 'y',
            spanGaps: false,
            ...(s.dots ? { paths: () => null } : {}),
            points: s.dots ? { show: true, size: 6, fill: color } : { show: many < 80, size: 5 },
          }
        }),
      ],
      axes: [
        {
          stroke: p.axis,
          grid: { show: false },
          ticks: { show: false },
          font: '12px Inter Variable, Inter, sans-serif',
        },
        axis(3, left, 'y'),
        ...(hasRight ? [axis(1, right, 'y2')] : []),
      ],
      scales: {
        x: { time: true },
        y: {
          range: fitY
            ? (_u, min, max) => {
                const pad = (max - min) * 0.08 || Math.abs(max) * 0.05 || 1
                return [min - pad, max + pad]
              }
            : (_u, min, max) => [Math.min(0, min), max > 0 ? max * (tip ? 1.2 : 1.08) : 1],
        },
      },
      cursor: { drag: { x: true, y: false }, points: { size: 7 } },
      focus: { alpha: 0.15 },
      legend: { show: legend && !listed, live: true },
      hooks: {
        init: tip ? [time.init, tip.init] : [time.init],
        setCursor: tip ? [time.move, tip.move] : [time.move],
        ...(marks?.length ? { draw: [(u: uPlot) => drawMarks(u, marks, p.axis, p.event, p.plate)] } : {}),
        ...(listed ? { setLegend: [(u: uPlot) => legendRef.current?.at(u.cursor.idx ?? null)] } : {}),
      },
    }
    const plot = new uPlot(opts, data, el)
    plotRef.current = plot
    // The legend wraps to more rows with many series: the plot gets the height it leaves.
    const legendEl = el.querySelector<HTMLElement>('.u-legend')
    const fit = () => {
      const legendH = legendEl ? legendEl.offsetHeight + 4 : 0
      plot.setSize({ width: Math.max(100, el.clientWidth), height: Math.max(120, el.clientHeight - legendH) })
    }
    fit()
    const ro = new ResizeObserver(fit)
    ro.observe(el)
    if (legendEl) ro.observe(legendEl)
    return () => {
      ro.disconnect()
      plotRef.current = null
      plot.destroy()
    }
  }, [data, series, colors, format, legend, listed, theme, marks, fitY])

  // Hide and show lines on the plot that is there, without building it again (and on a new plot, so the same
  // dependencies as above). uPlot draws after both have run.
  useEffect(() => {
    const plot = plotRef.current
    if (!plot) return
    plot.batch(() => {
      series.forEach((s, i) => {
        const on = !hidden.has(s.label)
        if (plot.series[i + 1].show !== on) plot.setSeries(i + 1, { show: on })
      })
    })
  }, [hidden, data, series, colors, format, legend, listed, theme, marks, fitY])

  const highlight = useCallback((i: number | null) => {
    plotRef.current?.setSeries(i == null ? null : i + 1, { focus: true })
  }, [])

  if (!list) return <div ref={ref} className="kx-chart" />
  return (
    <div className="kx-chart-box">
      <div className={`kx-chart-row${series.length > 6 ? ' side' : ''}`}>
        <div ref={ref} className="kx-chart" />
        <ChartLegend
          ref={legendRef}
          heading={list.heading}
          names={list.names}
          labels={series.map((s) => s.label)}
          colors={colors}
          data={data}
          hidden={hidden}
          onHidden={onHidden ?? (() => {})}
          onHighlight={highlight}
        />
      </div>
    </div>
  )
}
