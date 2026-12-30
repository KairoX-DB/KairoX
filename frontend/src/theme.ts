import { useEffect, useState } from 'react'

export type Theme = 'light' | 'dark'

const KEY = 'kairox-theme'

function apply(theme: Theme) {
  document.documentElement.setAttribute('data-bs-theme', theme)
}

/** Dark by default; the choice is kept in this browser. */
export function initialTheme(): Theme {
  const t = (localStorage.getItem(KEY) as Theme | null) ?? 'dark'
  apply(t)
  return t
}

export function useTheme(): [Theme, () => void] {
  const [theme, setTheme] = useState<Theme>(initialTheme)
  useEffect(() => {
    apply(theme)
    localStorage.setItem(KEY, theme)
    window.dispatchEvent(new Event('kairox-theme'))
  }, [theme])
  return [theme, () => setTheme((t) => (t === 'light' ? 'dark' : 'light'))]
}

/** The current theme, for code that draws its own colours (charts). */
export function useThemeName(): Theme {
  const read = () => (document.documentElement.getAttribute('data-bs-theme') as Theme | null) ?? 'dark'
  const [t, setT] = useState<Theme>(read)
  useEffect(() => {
    const h = () => setT(read())
    window.addEventListener('kairox-theme', h)
    return () => window.removeEventListener('kairox-theme', h)
  }, [])
  return t
}

/** Chart colours per theme (docs/design-spec.md). */
export function palette(t: Theme) {
  return t === 'dark'
    ? {
        series: ['#FF5C8A', '#FFB054', '#A89BFF', '#3DDC97', '#5CC8FF', '#FF8AD8', '#FFE066', '#8B7CF6'],
        axis: '#C3BCEB',
        grid: 'rgba(255,255,255,.10)',
        ok: '#3DDC97',
        warn: '#FFC266',
        event: '#5CC8FF',
        plate: 'rgba(40,29,98,.86)',
      }
    : {
        series: ['#D6336C', '#C2410C', '#5B4BC4', '#0F7B4F', '#1971C2', '#A61E4D', '#8F6A00', '#6741D9'],
        axis: '#40387A',
        grid: 'rgba(28,21,70,.12)',
        ok: '#0F7B4F',
        warn: '#9A5B00',
        event: '#1971C2',
        plate: 'rgba(255,255,255,.86)',
      }
}

/** Colour of line `i`: the palette first, then generated ones, so that many lines do not share a colour. */
export function seriesColor(t: Theme, i: number): string {
  const base = palette(t).series
  if (i < base.length) return base[i]
  const n = i - base.length
  const light = t === 'dark' ? [0.7, 0.58, 0.82] : [0.36, 0.28, 0.45]
  // The golden angle keeps neighbours far apart on the colour wheel.
  return hslToHex((20 + n * 137.508) % 360, t === 'dark' ? 0.78 : 0.7, light[n % light.length])
}

function hslToHex(h: number, s: number, l: number): string {
  const a = s * Math.min(l, 1 - l)
  const channel = (n: number) => {
    const k = (n + h / 30) % 12
    return Math.round(255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))))
      .toString(16)
      .padStart(2, '0')
  }
  return `#${channel(0)}${channel(8)}${channel(4)}`
}
