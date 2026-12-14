// Helpers for the Jobs page, kept pure so they can be tested.
import type { Job } from '../api/client.ts'

/** `key=value` lines (or `key=a,b`) to an export tag filter. */
export function parseTags(text: string): Record<string, string[]> {
  const out: Record<string, string[]> = {}
  for (const line of text.split('\n')) {
    const i = line.indexOf('=')
    if (i <= 0) continue
    const k = line.slice(0, i).trim()
    const vs = line
      .slice(i + 1)
      .split(',')
      .map((v) => v.trim())
      .filter(Boolean)
    if (k && vs.length) out[k] = [...new Set([...(out[k] ?? []), ...vs])]
  }
  return out
}

/** Comma or newline separated metric names and patterns. */
export function parseMetrics(text: string): string[] {
  return text
    .split(/[,\n]/)
    .map((m) => m.trim())
    .filter(Boolean)
}

/** One line on what a job does. */
export function describeJob(j: Job): string {
  const s = j.spec as Record<string, unknown>
  switch (s.type) {
    case 'export': {
      const metrics = (s.metrics as string[]).join(', ')
      const fmt = String(s.format ?? 'jsonl')
      const z = s.compression && s.compression !== 'none' && fmt !== 'parquet' ? ` + ${String(s.compression)}` : ''
      return `Export ${metrics} as ${fmt}${z}`
    }
    case 'import':
      return `${s.dry_run ? 'Check' : 'Import'} ${String(s.file_name ?? 'uploaded file')}`
    case 'import_kairosdb': {
      const prefix = s.metric_prefix ? ` (${String(s.metric_prefix)}*)` : ''
      return `${s.dry_run ? 'Check' : 'Import'} KairosDB keyspace ${String(s.keyspace ?? 'kairosdb')}${prefix}`
    }
    case 'config_backup':
      return 'Configuration and security backup'
    case 'db_snapshot':
      return 'Database snapshot'
    case 'db_restore':
      return `${s.dry_run ? 'Check' : s.mode === 'replace' ? 'Restore (replace) from' : 'Restore (merge) from'} database snapshot ${String(s.snapshot)}`
    case 'pack_blocks': {
      const m = (s.metrics as string[] | undefined) ?? []
      return `${s.dry_run ? 'Measure' : 'Compress'} stored history${m.length ? ` of ${m.join(', ')}` : ''}`
    }
    default:
      return String(s.type)
  }
}

/** Percent done, or null while the total is unknown. */
export function percent(j: Job): number | null {
  if (j.status === 'succeeded') return 100
  const { done, total } = j.progress
  return total > 0 ? Math.min(100, Math.round((done / total) * 100)) : null
}

export function bytes(n: number): string {
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024
    i++
  }
  return `${i ? n.toFixed(1) : n} ${units[i]}`
}

/** A file's contents as base64 (for the restore request). */
export async function fileBase64(f: File): Promise<string> {
  const buf = new Uint8Array(await f.arrayBuffer())
  let bin = ''
  for (let i = 0; i < buf.length; i += 0x8000) bin += String.fromCharCode(...buf.subarray(i, i + 0x8000))
  return btoa(bin)
}
