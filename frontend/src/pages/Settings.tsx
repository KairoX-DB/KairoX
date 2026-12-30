// Settings: every server setting, drawn from the schema the server sends
// (GET /api/v1/settings). A new setting or section on the server (object
// storage, connectors, ...) shows up here with no change to this file; give a
// new section an icon in ICONS if you like.
import {
  IconAdjustments,
  IconAlertTriangle,
  IconArrowBackUp,
  IconCloud,
  IconDatabase,
  IconFlame,
  IconListCheck,
  IconLock,
  IconNotebook,
  IconPlayerPlay,
  IconCalendarEvent,
  IconPlug,
  IconPlus,
  IconSearch,
  IconServer,
  IconServer2,
  IconShieldLock,
  IconWorld,
  IconX,
  type Icon,
} from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createContext, useContext, useMemo, useState, type ReactNode } from 'react'
import { Alert, Button, Card, Form, InputGroup } from 'react-bootstrap'
import { Link, Navigate, useParams } from 'react-router'
import { api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import BeastModeDialog from '../components/BeastModeDialog.tsx'
import SectionLayout, { SubPageHeader, type SectionItem } from '../components/SectionLayout.tsx'
import { SettingsError, settingsApi } from '../settings/api.ts'
import {
  describe,
  formatBytes,
  lockReason,
  matches,
  optionsToRaw,
  parseRaw,
  rawToOptions,
  same,
  toRaw,
  type OptionRow,
  type Raw,
} from '../settings/form.ts'
import type { ActionResult, SettingAction, SettingEntry, SettingsView } from '../settings/types.ts'
import { Select } from '../components/Select.tsx'

/** Sections shown on another page instead of under Settings, and where. */
const ELSEWHERE: Record<string, string> = { cluster: '/cluster/settings' }

/** Where a section's settings are edited. */
const sectionPath = (id: string) => ELSEWHERE[id] ?? `/settings/${id}`

/** Side menu icons by section id; unknown sections get a generic icon. */
const ICONS: Record<string, Icon> = {
  node: IconServer,
  http: IconWorld,
  https: IconLock,
  performance: IconFlame,
  storage: IconDatabase,
  cassandra: IconServer2,
  wal: IconNotebook,
  jobs: IconListCheck,
  security: IconShieldLock,
  object_storage: IconCloud,
  connectors: IconPlug,
  events: IconCalendarEvent,
}

/** Turned on and off through its own popup. */
const BEAST_MODE = 'performance.beast_mode'

/** Pending edits by key: what the field holds, or null to remove a saved secret. */
type Draft = Record<string, Raw | null>

interface Ctx {
  view: SettingsView
  draft: Draft
  edit: (e: SettingEntry, raw: Raw | null) => void
  discard: () => void
  save: () => void
  /** Save one setting now, leaving the other edits as they are. */
  saveNow: (e: SettingEntry, value: unknown) => void
  saving: boolean
  /** The edits as values for the API, or null while a field has an error. */
  values: () => Record<string, unknown> | null
  /** Messages from the form or the server, by key. */
  errors: Record<string, string>
  /** Messages not about one setting. */
  general: string[]
  /** What the last save did. */
  notice: string | null
  clearNotice: () => void
  search: string
  setSearch: (q: string) => void
  advanced: boolean
  setAdvanced: (on: boolean) => void
}

const SettingsContext = createContext<Ctx | null>(null)

function useSettings(): Ctx {
  const c = useContext(SettingsContext)
  if (!c) throw new Error('settings context missing')
  return c
}

/** Edits stay while the admin moves between groups, so one save covers them all. */
function useSettingsState(view: SettingsView | undefined): Ctx | null {
  const client = useQueryClient()
  const [draft, setDraft] = useState<Draft>({})
  const [serverErrors, setServerErrors] = useState<Record<string, string>>({})
  const [general, setGeneral] = useState<string[]>([])
  const [notice, setNotice] = useState<string | null>(null)
  const [search, setSearch] = useState('')
  const [advanced, setAdvanced] = useState(false)
  const byKey = useMemo(() => new Map((view?.settings ?? []).map((s) => [s.key, s])), [view])

  // Checked as the admin types; the server checks again on save.
  const formErrors = useMemo(() => {
    const out: Record<string, string> = {}
    for (const [key, raw] of Object.entries(draft)) {
      const e = byKey.get(key)
      if (!e || raw === null) continue
      const p = parseRaw(e, raw)
      if ('error' in p) out[key] = p.error
    }
    return out
  }, [draft, byKey])

  const mutation = useMutation({
    mutationFn: (values: Record<string, unknown>) => settingsApi.update(values),
    onSuccess: (v, values) => {
      client.setQueryData(['settings'], v)
      // The Overview shows whether beast mode is on.
      void client.invalidateQueries({ queryKey: ['server-metrics'] })
      setDraft((d) => Object.fromEntries(Object.entries(d).filter(([k]) => !(k in values))))
      setServerErrors({})
      setGeneral([])
      if (Object.keys(values).join() === BEAST_MODE) {
        setNotice(values[BEAST_MODE] ? 'Beast mode is on.' : 'Beast mode is off.')
        return
      }
      const applied = (v.applied ?? []).map((k) => byKey.get(k)?.label ?? k)
      setNotice(
        [
          'Saved.',
          applied.length ? `In effect now: ${applied.join(', ')}.` : '',
          v.restart_required ? 'Some changes wait for a restart.' : '',
        ]
          .filter(Boolean)
          .join(' '),
      )
    },
    onError: (err) => {
      setNotice(null)
      if (err instanceof SettingsError) {
        const keys = Object.keys(err.fieldErrors)
        setServerErrors(err.fieldErrors)
        setGeneral(err.errors.filter((m) => !keys.some((k) => m.startsWith(`${k}:`))))
      } else setGeneral([String(err)])
    },
  })

  function draftValues(): Record<string, unknown> | null {
    if (Object.keys(formErrors).length) return null
    const values: Record<string, unknown> = {}
    for (const [key, raw] of Object.entries(draft)) {
      const e = byKey.get(key)
      if (!e) continue
      const p = raw === null ? { value: null } : parseRaw(e, raw)
      if ('value' in p) values[key] = p.value
    }
    return values
  }

  if (!view) return null
  return {
    view,
    draft,
    edit: (e, raw) => {
      setNotice(null)
      setServerErrors(({ [e.key]: _gone, ...rest }) => rest)
      setDraft(({ [e.key]: _old, ...rest }) => {
        // Back to the saved value, or an emptied secret field: no edit.
        if (raw !== null && (e.secret ? raw === '' : same(raw, toRaw(e, e.value)))) return rest
        return { ...rest, [e.key]: raw }
      })
    },
    discard: () => {
      setDraft({})
      setServerErrors({})
      setGeneral([])
    },
    values: () => draftValues(),
    save: () => {
      const values = draftValues()
      if (values) mutation.mutate(values)
    },
    saveNow: (e, value) => mutation.mutate({ [e.key]: value }),
    saving: mutation.isPending,
    errors: { ...serverErrors, ...formErrors },
    general,
    notice,
    clearNotice: () => setNotice(null),
    search,
    setSearch,
    advanced,
    setAdvanced,
  }
}

/** The Settings section: a side menu of setting groups, one sub-page each. */
export default function SettingsSection() {
  const auth = useAuth()
  const q = useQuery({ queryKey: ['settings'], queryFn: settingsApi.get, enabled: auth.isAdmin })
  const ctx = useSettingsState(q.data)
  if (!auth.status) return null
  if (!auth.isAdmin)
    return (
      <div className="kx-glass kx-panel kx-empty" style={{ flex: 'none', minHeight: 260 }}>
        <div className="fw-semibold" style={{ color: 'var(--kx-text)', fontSize: 16 }}>
          The server settings need an administrator
        </div>
        <div className="text-secondary">Sign out and sign in again as an administrator to change them.</div>
      </div>
    )
  if (q.isError) return <Alert variant="danger">Could not load the settings: {q.error.message}</Alert>
  const items: SectionItem[] = (q.data?.sections ?? []).filter((s) => !ELSEWHERE[s.id]).map((s) => {
    const list = q.data?.settings.filter((x) => x.section === s.id) ?? []
    const unsaved = list.filter((x) => ctx && x.key in ctx.draft).length
    const changed = list.filter((x) => x.modified).length
    return {
      to: s.id,
      label: s.title,
      icon: ICONS[s.id] ?? IconAdjustments,
      hint: unsaved
        ? `${unsaved} unsaved`
        : list.some((x) => x.pending_restart)
          ? 'Restart needed'
          : changed
            ? `${changed} changed`
            : undefined,
    }
  })
  return (
    <SettingsContext.Provider value={ctx}>
      <SectionLayout
        title="Settings"
        base="/settings"
        items={items}
        description={q.data && <>Changes made here are saved on this server in {q.data.overrides_file}.</>}
      />
    </SettingsContext.Provider>
  )
}

/** `/settings`: open the first group. */
export function SettingsIndex() {
  const ctx = useContext(SettingsContext)
  const first = ctx?.view.sections.find((s) => !ELSEWHERE[s.id])
  return first ? <Navigate to={`/settings/${first.id}`} replace /> : <Loading />
}

const Loading = () => <div className="text-secondary p-3">Loading settings…</div>

/**
 * Settings of one section shown on another page (e.g. the cluster settings
 * under Cluster → Advanced), with their own save bar.
 */
export function SettingsPanel({ section, title }: { section: string; title?: string }) {
  const auth = useAuth()
  const q = useQuery({ queryKey: ['settings'], queryFn: settingsApi.get, enabled: auth.isAdmin })
  const ctx = useSettingsState(q.data)
  if (!auth.isAdmin) return <div className="text-secondary p-3">Changing these settings needs an administrator.</div>
  if (q.isError) return <Alert variant="danger">Could not load the settings: {q.error.message}</Alert>
  return (
    <SettingsContext.Provider value={ctx}>
      <SettingsGroup fixed={section} title={title} />
    </SettingsContext.Provider>
  )
}

/** One group of settings, or search results across every group. */
export function SettingsGroup({ fixed, title }: { fixed?: string; title?: string } = {}) {
  const ctx = useContext(SettingsContext)
  const { group: param = '' } = useParams()
  const group = fixed ?? param
  if (!ctx) return <Loading />
  const { view, search, setSearch, advanced, setAdvanced, draft } = ctx
  const section = view.sections.find((s) => s.id === group)
  if (!section) return <Navigate to="/settings" replace />
  if (!fixed && ELSEWHERE[group]) return <Navigate to={ELSEWHERE[group]} replace />
  const titles = new Map(view.sections.map((s) => [s.id, s.title]))
  const searching = search.trim() !== ''
  // On another page, search stays inside its own section.
  const pool = view.settings.filter((e) =>
    searching ? matches(e, search, titles.get(e.section)) && (!fixed || e.section === fixed) : e.section === section.id,
  )
  // Advanced settings stay visible once changed, edited or searched for.
  const shown = pool.filter((e) => advanced || searching || !e.advanced || e.modified || e.key in draft)
  const hidden = pool.length - shown.length
  const pending = view.settings.filter((e) => e.pending_restart)

  return (
    <>
      <SubPageHeader title={searching ? 'Search results' : (title ?? section.title)} help={!searching && group === 'performance' ? 'beastMode' : 'settings'}>
        {searching ? `${shown.length} settings match “${search.trim()}”.` : section.help}
      </SubPageHeader>
      <div className="kx-set-bar">
        <div className="kx-field kx-search">
          <IconSearch size={17} aria-hidden="true" />
          <input
            type="search"
            value={search}
            placeholder={fixed ? 'Search these settings' : 'Search all settings'}
            aria-label={fixed ? 'Search these settings' : 'Search all settings'}
            onChange={(e) => setSearch(e.target.value)}
          />
        </div>
        <Form.Check
          type="switch"
          id="kx-set-advanced"
          label="Show advanced settings"
          checked={advanced}
          onChange={(e) => setAdvanced(e.target.checked)}
        />
      </div>
      {pending.length > 0 && (
        <Alert variant="warning" className="kx-set-alert">
          <IconAlertTriangle size={18} className="me-2" aria-hidden="true" />
          <strong>Restart required.</strong> Saved, but not in effect until KairoX restarts:{' '}
          {pending.map((e) => e.label).join(', ')}. Restart with <code>sudo systemctl restart kairox</code>, or restart
          the container.
        </Alert>
      )}
      {ctx.notice && (
        <Alert variant="success" className="kx-set-alert" dismissible onClose={ctx.clearNotice}>
          {ctx.notice}
        </Alert>
      )}
      <Card className="kx-set-card">
        <Card.Body>
          {!searching && section.actions.map((a) => <ActionButton key={a.id} action={a} />)}
          {shown.length === 0 && <div className="text-secondary py-3">No settings match.</div>}
          {searching
            ? view.sections
                .filter((s) => shown.some((e) => e.section === s.id))
                .map((s) => (
                  <div key={s.id}>
                    <div className="kx-set-group">{s.title}</div>
                    {shown
                      .filter((e) => e.section === s.id)
                      .map((e) => (
                        <SettingRow key={e.key} e={e} />
                      ))}
                  </div>
                ))
            : shown.map((e) => <SettingRow key={e.key} e={e} />)}
          {hidden > 0 && (
            <button type="button" className="btn btn-link btn-sm px-0 mt-2" onClick={() => setAdvanced(true)}>
              Show {hidden} advanced {hidden === 1 ? 'setting' : 'settings'}
            </button>
          )}
        </Card.Body>
        <SaveBar />
      </Card>
    </>
  )
}

/** A section button (e.g. Test connection), run with the values as edited. */
function ActionButton({ action }: { action: SettingAction }) {
  const { values, draft } = useSettings()
  const run = useMutation({
    mutationFn: () => {
      const v = values()
      if (!v) throw new Error('Fix the fields marked in red first.')
      return settingsApi.action(action.id, v)
    },
  })
  const r: ActionResult | undefined = run.data
  const unsaved = Object.keys(draft).length > 0
  return (
    <div className="kx-set-action">
      <Button variant="secondary" onClick={() => run.mutate()} disabled={run.isPending}>
        <IconPlayerPlay size={16} className="me-1" aria-hidden="true" />
        {run.isPending ? 'Working…' : action.label}
      </Button>
      <div className="small">
        {run.isError && <div className="kx-set-error">{run.error.message}</div>}
        {r && (
          <div role="status" className="d-flex align-items-center gap-2">
            <span className="kx-dot" style={{ background: r.ok ? 'var(--kx-ok)' : 'var(--kx-bad)' }} />
            <span style={{ color: r.ok ? 'var(--kx-ok)' : 'var(--kx-bad)' }}>
              {typeof r.title === 'string' ? r.title : r.ok ? 'Works' : 'Failed'}
              {r.message ? `: ${r.message}` : ''}
              {typeof r.millis === 'number' ? ` (${r.millis} ms)` : ''}
            </span>
          </div>
        )}
        {!r && !run.isError && (
          <span className="text-secondary">
            {action.help}
            {unsaved ? ' Uses your unsaved changes.' : ''}
          </span>
        )}
      </div>
    </div>
  )
}

/** Name/value rows; values of secret names stay hidden and are kept unless replaced. */
function OptionsEditor({
  e,
  id,
  raw,
  disabled,
  onChange,
}: {
  e: SettingEntry
  id: string
  raw: Raw | null
  disabled: boolean
  onChange: (r: Raw) => void
}) {
  const rows = rawToOptions(raw)
  const set = (next: OptionRow[]) => onChange(optionsToRaw(next))
  const secret = (name: string) => e.secret_keys?.includes(name.trim()) ?? false
  const listId = `${id}-names`
  return (
    <div className="kx-opts">
      <datalist id={listId}>
        {(e.suggested ?? []).map((n) => (
          <option key={n} value={n} />
        ))}
      </datalist>
      {rows.length === 0 && <div className="kx-set-note">{e.default_text ?? 'None'}</div>}
      {rows.map(([name, value], i) => (
        <div className="kx-opt-row" key={i}>
          <Form.Control
            id={i === 0 ? id : undefined}
            aria-label="Name"
            list={listId}
            value={name}
            disabled={disabled}
            spellCheck={false}
            placeholder="name"
            onChange={(ev) => set(rows.map((r, j) => (j === i ? [ev.target.value, r[1] === null ? '' : r[1]] : r)))}
          />
          <Form.Control
            aria-label={`Value of ${name || 'option'}`}
            type={secret(name) ? 'password' : 'text'}
            autoComplete={secret(name) ? 'new-password' : 'off'}
            value={value ?? ''}
            disabled={disabled}
            spellCheck={false}
            placeholder={value === null ? 'Saved (hidden). Type to replace.' : 'value'}
            onChange={(ev) => set(rows.map((r, j) => (j === i ? [r[0], ev.target.value] : r)))}
          />
          <button
            type="button"
            className="kx-row-btn"
            aria-label={`Remove ${name || 'option'}`}
            disabled={disabled}
            onClick={() => set(rows.filter((_, j) => j !== i))}
          >
            <IconX size={15} />
          </button>
        </div>
      ))}
      {!disabled && (
        <button type="button" className="kx-add align-self-start" onClick={() => set([...rows, ['', '']])}>
          <IconPlus size={14} className="me-1" aria-hidden="true" />
          Add option
        </button>
      )}
    </div>
  )
}

/** Card footer with the unsaved count, problems and Save / Discard. */
function SaveBar() {
  const { draft, discard, save, saving, errors, general, view } = useSettings()
  const keys = Object.keys(draft)
  if (keys.length === 0 && general.length === 0) return null
  const titles = new Map(view.sections.map((s) => [s.id, s.title]))
  const wrong = Object.keys(errors)
    .map((k) => view.settings.find((s) => s.key === k))
    .filter((e): e is SettingEntry => !!e)
  return (
    <Card.Footer className="kx-set-foot">
      <div className="me-auto small">
        {general.map((m) => (
          <div key={m} className="kx-set-error">
            {m}
          </div>
        ))}
        {wrong.length > 0 && (
          <div className="kx-set-error">
            Please check:{' '}
            {wrong.map((e, i) => (
              <span key={e.key}>
                {i > 0 && ', '}
                <Link to={sectionPath(e.section)}>
                  {e.label} ({titles.get(e.section)})
                </Link>
              </span>
            ))}
          </div>
        )}
        {keys.length > 0 && (
          <span>
            {keys.length} unsaved {keys.length === 1 ? 'change' : 'changes'}
          </span>
        )}
      </div>
      <Button variant="secondary" onClick={discard} disabled={saving}>
        Discard
      </Button>
      <Button onClick={save} disabled={saving || keys.length === 0 || wrong.length > 0}>
        {saving ? 'Saving…' : 'Save changes'}
      </Button>
    </Card.Footer>
  )
}

function Badge({ kind = '', children }: { kind?: string; children: ReactNode }) {
  return <span className={`kx-badge ${kind}`}>{children}</span>
}

/** The beast mode switch: it takes effect at once, after a popup that says what it does. */
function BeastModeSwitch({ e, id, disabled }: { e: SettingEntry; id: string; disabled: boolean }) {
  const { saveNow, saving } = useSettings()
  const [asking, setAsking] = useState(false)
  const cluster = useQuery({ queryKey: ['cluster'], queryFn: api.cluster })
  const servers = cluster.data?.enabled ? cluster.data.members.length : 1
  const on = e.value === true
  return (
    <>
      <Form.Check
        type="switch"
        id={id}
        label={on ? 'On' : 'Off'}
        checked={on}
        disabled={disabled || saving}
        onChange={(ev) => (ev.target.checked ? setAsking(true) : saveNow(e, false))}
      />
      {servers > 1 && (
        <div className="kx-set-note">The same on all {servers} servers. A change reaches the others in about 30 seconds.</div>
      )}
      <BeastModeDialog
        show={asking}
        servers={servers}
        onCancel={() => setAsking(false)}
        onConfirm={() => {
          // Closed first: the server may ask for an electronic signature.
          setAsking(false)
          saveNow(e, true)
        }}
      />
    </>
  )
}

function SettingRow({ e }: { e: SettingEntry }) {
  const { draft, edit, errors } = useSettings()
  const beast = e.key === BEAST_MODE
  const edited = e.key in draft
  const raw: Raw | null = edited ? draft[e.key] : e.secret ? '' : toRaw(e, e.value)
  const lock = lockReason(e)
  const error = errors[e.key]
  const id = `setting-${e.key}`
  const atDefault = e.secret ? !e.is_set : same(e.value, e.default)

  return (
    <div className={`kx-set-row${error ? ' has-error' : ''}`}>
      <div className="kx-set-info">
        <label className="kx-set-name" htmlFor={id} id={`${id}-label`}>
          {e.label}
          {edited && <Badge kind="unsaved">Unsaved</Badge>}
          {!edited && e.modified && <Badge kind="changed">Changed</Badge>}
          {e.pending_restart && <Badge kind="warn">Restart needed</Badge>}
          {e.cluster_wide && <Badge>All servers</Badge>}
          {lock && (
            <Badge>
              <IconLock size={11} className="me-1" aria-hidden="true" />
              Locked
            </Badge>
          )}
        </label>
        <div className="kx-set-help">{e.help}</div>
        <div className="kx-set-meta">
          Default: {describe(e, e.default)}
          {' · '}
          {e.restart ? 'applies after a restart' : 'applies at once'}
          {e.cluster_wide && ' on every server of the cluster'}
          {e.source === 'file' && ' · set in kairox.toml'}
          {' · '}
          <code>{e.key}</code>
        </div>
      </div>
      <div className="kx-set-control">
        {beast ? (
          <BeastModeSwitch e={e} id={id} disabled={!!lock} />
        ) : (
          <Control e={e} id={id} raw={raw} disabled={!!lock} onChange={(r) => edit(e, r)} />
        )}
        {lock && <div className="kx-set-note">{lock}</div>}
        {error && (
          <div className="kx-set-error" role="alert">
            {error}
          </div>
        )}
        {!lock && !beast && (edited || !atDefault) && (
          <button
            type="button"
            className="kx-set-reset"
            onClick={() =>
              edited ? edit(e, e.secret ? '' : toRaw(e, e.value)) : edit(e, e.secret ? null : toRaw(e, e.default))
            }
          >
            <IconArrowBackUp size={14} aria-hidden="true" />
            {edited ? 'Undo' : 'Reset to default'}
          </button>
        )}
      </div>
    </div>
  )
}

/** The input for one setting, by its type. */
function Control({
  e,
  id,
  raw,
  disabled,
  onChange,
}: {
  e: SettingEntry
  id: string
  raw: Raw | null
  disabled: boolean
  onChange: (r: Raw | null) => void
}) {
  const text = typeof raw === 'string' ? raw : ''
  if (e.type === 'bool')
    return (
      <Form.Check
        type="switch"
        id={id}
        label={raw === true ? 'On' : 'Off'}
        checked={raw === true}
        disabled={disabled}
        onChange={(ev) => onChange(ev.target.checked)}
      />
    )
  if (e.type === 'choice' && e.options) {
    const current = e.options.find((o) => o.value === text)
    return (
      <>
        {e.options.length <= 3 ? (
          <div className="kx-seg wrap" role="radiogroup" aria-labelledby={`${id}-label`}>
            {e.options.map((o) => (
              <button
                key={o.value}
                type="button"
                role="radio"
                aria-checked={o.value === text}
                className={o.value === text ? 'on' : ''}
                disabled={disabled}
                onClick={() => onChange(o.value)}
              >
                {o.label}
              </button>
            ))}
          </div>
        ) : (
          <Select id={id} value={text} disabled={disabled} onChange={(ev) => onChange(ev.target.value)}>
            {e.options.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </Select>
        )}
        {current?.help && <div className="kx-set-note">{current.help}</div>}
      </>
    )
  }
  if (e.type === 'options')
    return <OptionsEditor e={e} id={id} raw={raw} disabled={disabled} onChange={onChange} />
  if (e.secret)
    return (
      <InputGroup>
        <Form.Control
          id={id}
          type="password"
          autoComplete="new-password"
          value={text}
          disabled={disabled}
          placeholder={
            raw === null ? 'Will be removed when you save' : e.is_set ? 'Saved (hidden). Type to replace.' : 'Not set'
          }
          onChange={(ev) => onChange(ev.target.value)}
        />
        {e.is_set && raw !== null && !disabled && (
          <Button variant="secondary" onClick={() => onChange(null)}>
            Remove
          </Button>
        )}
      </InputGroup>
    )
  if (e.type === 'paragraph')
    return (
      <Form.Control
        id={id}
        as="textarea"
        rows={4}
        value={text}
        disabled={disabled}
        placeholder={e.placeholder ?? (e.optional ? 'Not set' : '')}
        onChange={(ev) => onChange(ev.target.value)}
      />
    )
  if (e.type === 'list' || e.type === 'map')
    return (
      <>
        <Form.Control
          id={id}
          as="textarea"
          rows={2}
          value={text}
          disabled={disabled}
          spellCheck={false}
          placeholder={
            e.placeholder ?? (e.type === 'map' ? 'name = number, one per line' : 'One per line, or separated by commas')
          }
          onChange={(ev) => onChange(ev.target.value)}
        />
        {!text && e.default_text && <div className="kx-set-note">Empty means: {e.default_text}</div>}
      </>
    )
  const n = Number(text.replace(/[,_\s]/g, ''))
  const input = (
    <Form.Control
      id={id}
      value={text}
      disabled={disabled}
      inputMode={e.type === 'integer' ? 'numeric' : undefined}
      spellCheck={false}
      placeholder={e.placeholder ?? e.default_text ?? (e.optional ? 'Not set' : '')}
      onChange={(ev) => onChange(ev.target.value)}
    />
  )
  return (
    <>
      {e.unit ? (
        <InputGroup>
          {input}
          <InputGroup.Text>{e.unit}</InputGroup.Text>
        </InputGroup>
      ) : (
        input
      )}
      {e.unit === 'bytes' && text && Number.isFinite(n) && n > 0 && (
        <div className="kx-set-note">= {formatBytes(n)}</div>
      )}
      {e.type === 'integer' && e.min !== undefined && e.max !== undefined && e.max < 1e12 && (
        <div className="kx-set-note">
          From {e.min.toLocaleString('en-US')} to {e.max.toLocaleString('en-US')}
        </div>
      )}
      {e.placeholder && e.default_text && !text && <div className="kx-set-note">Empty means: {e.default_text}</div>}
    </>
  )
}
