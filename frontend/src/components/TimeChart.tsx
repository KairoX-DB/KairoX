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
  /** Fit the y axis to the data instead of starting at 0. */
  fitY?: boolean
}

const NONE: ReadonlySet<string> = new Set()

export interface Mark {
  start: number
  end?: number
  label: string
}

/** Draw annotation lines and bands over the plot area. */
function drawMarks(u: uPlot, marks: Mark[], color: string) {
  const ctx = u.ctx
  const { left, top, width, height } = u.bbox
  ctx.save()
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
  ctx.restore()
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
  const { data, series, format, legend = true, list, hidden = NONE, onHidden, marks, fitY } = props
  const ref = useRef<HTMLDivElement>(null)
  const theme = useThemeName()
  const plotRef = useRef<uPlot | null>(null)
  const legendRef = useRef<LegendHandle>(null)
  const listed = !!list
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
            : (_u, min, max) => [Math.min(0, min), max > 0 ? max * 1.08 : 1],
        },
      },
      cursor: { drag: { x: true, y: false }, points: { size: 7 } },
      focus: { alpha: 0.15 },
      legend: { show: legend && !listed, live: true },
      hooks: {
        init: [time.init],
        setCursor: [time.move],
        ...(marks?.length ? { draw: [(u: uPlot) => drawMarks(u, marks, p.axis)] } : {}),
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
