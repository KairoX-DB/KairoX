import { UI_HEADERS } from '../api/client.ts'
import type { ActionResult, SettingsErrors, SettingsView } from './types.ts'

/** A refused settings change, with a message per setting key. */
export class SettingsError extends Error {
  readonly status: number
  readonly errors: string[]
  readonly fieldErrors: Record<string, string>
  constructor(status: number, body: SettingsErrors) {
    super(body.errors.join('; ') || `HTTP ${status}`)
    this.status = status
    this.errors = body.errors
    this.fieldErrors = body.field_errors ?? {}
  }
}

async function call<T = SettingsView>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json', ...UI_HEADERS },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!res.ok) {
    let parsed: SettingsErrors = { errors: [] }
    try {
      parsed = (await res.json()) as SettingsErrors
    } catch {
      // body was not JSON
    }
    throw new SettingsError(res.status, parsed)
  }
  return (await res.json()) as T
}

export const settingsApi = {
  get: () => call('GET', '/api/v1/settings'),
  /** Change several settings at once; all or nothing. */
  update: (values: Record<string, unknown>) => call('PATCH', '/api/v1/settings', { values }),
  reset: (keys: string[]) => call('POST', '/api/v1/settings/reset', { keys }),
  /** Run a section button with the edited (unsaved) values; nothing is saved. */
  action: (id: string, values: Record<string, unknown>) =>
    call<ActionResult>('POST', `/api/v1/settings/actions/${encodeURIComponent(id)}`, { values }),
}
