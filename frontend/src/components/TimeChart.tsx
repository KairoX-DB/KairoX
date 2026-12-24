import { useEffect, useRef } from 'react'
import uPlot from 'uplot'
import 'uplot/dist/uPlot.min.css'
import { palette, useThemeName } from '../theme.ts'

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
  data: [number[], ...(number | null)[][]]
  series: SeriesStyle[]
  /** Format y-axis ticks (left, right). */
  format?: [(v: number) => string, ((v: number) => string)?]
  legend?: boolean
  /** Annotations: a line at `start` or a band to `end` (seconds), labelled. */
  marks?: Mark[]
  /** Fit the y axis to the data instead of starting at 0. */
  fitY?: boolean
}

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

/** Line chart that fills its container (width and height) and follows the theme. */
export default function TimeChart({ data, series, format, legend = true, marks, fitY }: TimeChartProps) {
  const ref = useRef<HTMLDivElement>(null)
  const theme = useThemeName()

  useEffect(() => {
    const el = ref.current
    if (!el) return
    const p = palette(theme)
    const left = format?.[0] ?? short
    const right = format?.[1] ?? short
    const hasRight = series.some((s) => s.right)
    const axis = (side: 1 | 3, fmt: (v: number) => string, scale: string): uPlot.Axis => ({
      scale,
      side,
      stroke: p.axis,
      grid: { stroke: p.grid, width: 1, show: side === 3 },
      ticks: { show: false },
      font: '11.5px Inter Variable, Inter, sans-serif',
      size: 54,
      values: (_u, vals) => vals.map((v) => (v == null ? '' : fmt(v))),
    })
    const many = data[0].length
    const opts: uPlot.Options = {
      width: Math.max(100, el.clientWidth),
      height: Math.max(120, el.clientHeight),
      series: [
        {},
        ...series.map((s, i) => {
          const color = s.color ?? p.series[i % p.series.length]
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
          font: '11.5px Inter Variable, Inter, sans-serif',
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
      legend: { show: legend, live: true },
      hooks: marks?.length ? { draw: [(u: uPlot) => drawMarks(u, marks, p.axis)] } : undefined,
    }
    const plot = new uPlot(opts, data, el)
    // The legend wraps to more rows with many series: the plot gets the height it leaves.
    const legendEl = el.querySelector<HTMLElement>('.u-legend')
    const fit = () => {
      const legendH = legend && legendEl ? legendEl.offsetHeight + 4 : 0
      plot.setSize({ width: Math.max(100, el.clientWidth), height: Math.max(120, el.clientHeight - legendH) })
    }
    fit()
    const ro = new ResizeObserver(fit)
    ro.observe(el)
    if (legendEl) ro.observe(legendEl)
    return () => {
      ro.disconnect()
      plot.destroy()
    }
  }, [data, series, format, legend, theme, marks, fitY])

  return <div ref={ref} className="kx-chart" />
}
