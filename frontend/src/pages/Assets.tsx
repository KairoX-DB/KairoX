// Assets section: the ISA-95 asset tree, the series bound to each asset, and the
// deadband / swinging-door compression rules. Every sub-page is one fixed view; only
// the panels inside it scroll.

import {
  IconChevronDown,
  IconChevronRight,
  IconEdit,
  IconPlus,
  IconSearch,
  IconTrash,
  IconX,
} from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useMemo, useState, type ReactNode } from 'react'
import { Alert, Badge, Button, Card, Form, InputGroup, Table } from 'react-bootstrap'
import { Link, useSearchParams } from 'react-router'
import {
  api,
  ApiError,
  type Asset,
  type AssetDetail,
  type AssetInput,
  type AssetLevelInfo,
  type Binding,
  type CompressionMode,
  type CompressionPreviewResult,
  type CompressionRule,
} from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import TimeChart from '../components/TimeChart.tsx'
import { DEFAULT_STATE, encodeState } from '../query/build.ts'
import { Help, HelpLabel } from '../components/Help.tsx'
import type { HelpTopic } from '../help/topics.tsx'
import { Select } from '../components/Select.tsx'

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))

function useLevels() {
  const q = useQuery({ queryKey: ['asset-levels'], queryFn: api.assetLevels, staleTime: Infinity })
  const byId = useMemo(() => new Map((q.data ?? []).map((l) => [l.id, l])), [q.data])
  return { list: q.data ?? [], byId }
}

function useAssets() {
  return useQuery({ queryKey: ['assets'], queryFn: () => api.assets(), refetchInterval: 60_000 })
}

/** Edit controls: shown unless the server needs a login nobody gave (it still checks every change). */
function useCanEdit() {
  const auth = useAuth()
  return auth.isAdmin || auth.signedIn || auth.status?.access_mode !== 'authenticated'
}

function LevelBadge({ level, levels }: { level: string; levels: Map<string, AssetLevelInfo> }) {
  return <span className="kx-level">{levels.get(level)?.label ?? level}</span>
}

/** A Query page link showing the series of a binding. */
const queryLink = (metric: string, tags?: Record<string, string> | null) =>
  `/query?q=${encodeURIComponent(
    encodeState({
      ...DEFAULT_STATE,
      metric,
      range: { mode: 'relative', value: 6, unit: 'hours' },
      tags: Object.entries(tags ?? {}).map(([key, value]) => ({ key, values: [value] })),
    }),
  )}`

const tagText = (tags?: Record<string, string> | null) =>
  Object.entries(tags ?? {})
    .map(([k, v]) => `${k}=${v}`)
    .join(', ')

function parseTags(text: string): Record<string, string> {
  const out: Record<string, string> = {}
  for (const part of text.split(',')) {
    const [k, ...rest] = part.split('=')
    const key = k?.trim()
    const value = rest.join('=').trim()
    if (key && value) out[key] = value
  }
  return out
}

function formatValue(v: unknown) {
  if (typeof v === 'number') return Number.isInteger(v) ? String(v) : v.toPrecision(6).replace(/\.?0+$/, '')
  if (v == null) return '–'
  return String(v)
}

const ago = (ts: number) => {
  const s = Math.max(0, Math.round((Date.now() - ts) / 1000))
  if (s < 90) return `${s} s ago`
  if (s < 5400) return `${Math.round(s / 60)} min ago`
  return new Date(ts).toLocaleString()
}

// ---------------------------------------------------------------- tree

interface Node {
  asset: Asset
  children: Node[]
}

function buildTree(assets: Asset[]): Node[] {
  const nodes = new Map(assets.map((a) => [a.id, { asset: a, children: [] as Node[] }]))
  const roots: Node[] = []
  for (const n of nodes.values()) {
    const p = n.asset.parent ? nodes.get(n.asset.parent) : undefined
    ;(p ? p.children : roots).push(n)
  }
  const sort = (list: Node[]) => {
    list.sort((a, b) => a.asset.name.localeCompare(b.asset.name, undefined, { numeric: true }))
    list.forEach((n) => sort(n.children))
  }
  sort(roots)
  return roots
}

function TreeRows({
  nodes,
  depth,
  open,
  toggle,
  selected,
  select,
  visible,
  levels,
}: {
  nodes: Node[]
  depth: number
  open: Set<string>
  toggle: (id: string) => void
  selected: string | null
  select: (id: string) => void
  visible: Set<string> | null
  levels: Map<string, AssetLevelInfo>
}) {
  return (
    <>
      {nodes
        .filter((n) => !visible || visible.has(n.asset.id))
        .map((n) => {
          const id = n.asset.id
          const expanded = visible ? true : open.has(id)
          return (
            <div key={id}>
              <div
                className={`kx-tree-row${selected === id ? ' active' : ''}`}
                style={{ paddingLeft: 6 + depth * 16 }}
                role="treeitem"
                aria-selected={selected === id}
                aria-expanded={n.children.length ? expanded : undefined}
              >
                <button
                  type="button"
                  className="kx-tree-toggle"
                  onClick={() => toggle(id)}
                  aria-label={expanded ? 'Collapse' : 'Expand'}
                  disabled={!n.children.length}
                >
                  {n.children.length ? expanded ? <IconChevronDown size={14} /> : <IconChevronRight size={14} /> : null}
                </button>
                <button type="button" className="kx-tree-name" onClick={() => select(id)} title={n.asset.path}>
                  {n.asset.name}
                </button>
                {n.asset.bindings.length > 0 && (
                  <span className="kx-tree-count" title="Bound series">
                    {n.asset.bindings.length}
                  </span>
                )}
                <LevelBadge level={n.asset.level} levels={levels} />
              </div>
              {expanded && n.children.length > 0 && (
                <TreeRows
                  nodes={n.children}
                  depth={depth + 1}
                  open={open}
                  toggle={toggle}
                  selected={selected}
                  select={select}
                  visible={visible}
                  levels={levels}
                />
              )}
            </div>
          )
        })}
    </>
  )
}

type Panel = { kind: 'view' } | { kind: 'edit' } | { kind: 'new'; parent: string | null }

export function AssetTreePage() {
  const assets = useAssets()
  const levels = useLevels()
  const canEdit = useCanEdit()
  const [params, setParams] = useSearchParams()
  const selected = params.get('asset')
  const [panel, setPanel] = useState<Panel>({ kind: 'view' })
  const [filter, setFilter] = useState('')
  /** Rows the user opened (true) or closed (false); others follow the selection. */
  const [toggled, setToggled] = useState<Map<string, boolean>>(new Map())

  const list = useMemo(() => assets.data ?? [], [assets.data])
  const tree = useMemo(() => buildTree(list), [list])
  const byId = useMemo(() => new Map(list.map((a) => [a.id, a])), [list])

  // With a filter: matching assets and every asset above them.
  const visible = useMemo(() => {
    const f = filter.trim().toLowerCase()
    if (!f) return null
    const keep = new Set<string>()
    for (const a of list) {
      const hit =
        a.path.toLowerCase().includes(f) || a.bindings.some((b) => b.metric.toLowerCase().includes(f))
      if (!hit) continue
      let cur: Asset | undefined = a
      while (cur && !keep.has(cur.id)) {
        keep.add(cur.id)
        cur = cur.parent ? byId.get(cur.parent) : undefined
      }
    }
    return keep
  }, [filter, list, byId])

  // Every asset above the selection is open (also when it came from a link), unless closed by hand.
  const open = useMemo(() => {
    const o = new Set<string>()
    let cur = selected ? byId.get(selected)?.parent : undefined
    while (cur && !o.has(cur)) {
      o.add(cur)
      cur = byId.get(cur)?.parent
    }
    for (const [id, on] of toggled) {
      if (on) o.add(id)
      else o.delete(id)
    }
    return o
  }, [selected, byId, toggled])
  const select = (id: string | null) => {
    setPanel({ kind: 'view' })
    setParams(id ? { asset: id } : {})
    // Reopen the path to the new selection.
    setToggled((t) => {
      const n = new Map(t)
      let cur = id ? byId.get(id)?.parent : undefined
      while (cur) {
        n.delete(cur)
        cur = byId.get(cur)?.parent
      }
      return n
    })
  }
  const toggle = (id: string) => setToggled((t) => new Map(t).set(id, !open.has(id)))

  const current = selected ? byId.get(selected) : undefined

  return (
    <>
      <SubPageHeader title="Asset tree" help="assets">
        The plant as ISA-95 levels, from enterprise down to control modules. Bind each asset to the series that
        measure it to see its live values here.
      </SubPageHeader>
      <div className="kx-asset-split">
        <Card className="kx-asset-tree">
          <Card.Header className="gap-2">
            <InputGroup size="sm">
              <InputGroup.Text>
                <IconSearch size={14} />
              </InputGroup.Text>
              <Form.Control
                placeholder="Find an asset or metric"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                aria-label="Find an asset or metric"
              />
            </InputGroup>
            {canEdit && (
              <Button size="sm" title="New top-level asset" onClick={() => setPanel({ kind: 'new', parent: null })}>
                <IconPlus size={16} />
              </Button>
            )}
          </Card.Header>
          <div className="kx-asset-tree-body" role="tree" aria-label="Assets">
            {assets.isError && <Alert variant="danger">{errorText(assets.error)}</Alert>}
            {assets.data?.length === 0 && (
              <p className="text-secondary small p-2 mb-0">
                No assets yet. Start with your enterprise or a site using the + button.
              </p>
            )}
            {visible?.size === 0 && <p className="text-secondary small p-2 mb-0">Nothing matches.</p>}
            <TreeRows
              nodes={tree}
              depth={0}
              open={open}
              toggle={toggle}
              selected={selected}
              select={select}
              visible={visible}
              levels={levels.byId}
            />
          </div>
        </Card>
        <div className="kx-asset-side">
          {panel.kind === 'new' && (
            <AssetForm
              key={`new-${panel.parent}`}
              parent={panel.parent ? byId.get(panel.parent) : undefined}
              assets={list}
              onDone={(id) => (id ? select(id) : setPanel({ kind: 'view' }))}
            />
          )}
          {panel.kind === 'edit' && current && (
            <AssetForm key={`edit-${current.id}`} asset={current} assets={list} onDone={() => setPanel({ kind: 'view' })} />
          )}
          {panel.kind === 'view' && current && (
            <AssetView
              key={current.id}
              id={current.id}
              levels={levels.byId}
              canEdit={canEdit}
              onEdit={() => setPanel({ kind: 'edit' })}
              onAddChild={() => setPanel({ kind: 'new', parent: current.id })}
              onSelect={select}
            />
          )}
          {panel.kind === 'view' && !current && <TreeHelp count={list.length} levels={levels.list} />}
        </div>
      </div>
    </>
  )
}

function TreeHelp({ count, levels }: { count: number; levels: AssetLevelInfo[] }) {
  return (
    <Card>
      <Card.Body>
        <h3 className="card-title">{count ? 'Pick an asset' : 'Model your plant'}</h3>
        <p className="text-secondary">
          {count
            ? 'Select an asset on the left to see its details and the latest values of its series.'
            : 'Add the top of your hierarchy first, then the levels below it.'}
        </p>
        <div className="kx-level-ladder">
          {levels.map((l) => (
            <div key={l.id} style={{ paddingLeft: l.rank * 14 }}>
              <span className="kx-level">{l.label}</span>
            </div>
          ))}
        </div>
      </Card.Body>
    </Card>
  )
}

function AssetView({
  id,
  levels,
  canEdit,
  onEdit,
  onAddChild,
  onSelect,
}: {
  id: string
  levels: Map<string, AssetLevelInfo>
  canEdit: boolean
  onEdit: () => void
  onAddChild: () => void
  onSelect: (id: string | null) => void
}) {
  const client = useQueryClient()
  const detail = useQuery({ queryKey: ['asset', id], queryFn: () => api.asset(id) })
  const [below, setBelow] = useState(false)
  const values = useQuery({
    queryKey: ['asset-values', id, below],
    queryFn: () => api.assetValues(id, below),
    refetchInterval: 15_000,
  })
  const [confirm, setConfirm] = useState(false)
  const remove = useMutation({
    mutationFn: () => api.deleteAsset(id, true),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ['assets'] })
      onSelect(detail.data?.parent ?? null)
    },
  })
  const a: AssetDetail | undefined = detail.data
  if (detail.isError) return <Alert variant="danger">{errorText(detail.error)}</Alert>
  if (!a) return null
  const attrs = Object.entries(a.attributes ?? {})
  return (
    <>
      <Card>
        <Card.Header>
          <div className="me-auto min-w-0">
            <div className="small text-secondary text-truncate" title={a.path}>
              {a.path}
            </div>
            <Card.Title className="d-flex align-items-center gap-2 mb-0">
              {a.name} <LevelBadge level={a.level} levels={levels} />
            </Card.Title>
          </div>
          {canEdit && (
            <div className="d-flex gap-1">
              <Button size="sm" variant="ghost-primary" title="Edit, move or bind series" onClick={onEdit}>
                <IconEdit size={16} />
              </Button>
              {(levels.get(a.level)?.children.length ?? 0) > 0 && (
                <Button size="sm" variant="ghost-primary" title="Add an asset below" onClick={onAddChild}>
                  <IconPlus size={16} />
                </Button>
              )}
              <Button size="sm" variant="ghost-danger" title="Delete" onClick={() => setConfirm(true)}>
                <IconTrash size={16} />
              </Button>
            </div>
          )}
        </Card.Header>
        <Card.Body>
          {confirm && (
            <Alert variant="warning" className="d-flex align-items-center gap-2">
              <span className="me-auto">
                Delete {a.name}
                {a.children.length > 0 && ' and every asset below it'}? Bound data is not deleted.
              </span>
              <Button size="sm" variant="danger" onClick={() => remove.mutate()} disabled={remove.isPending}>
                Delete
              </Button>
              <Button size="sm" variant="secondary" onClick={() => setConfirm(false)}>
                Keep
              </Button>
            </Alert>
          )}
          {remove.isError && <Alert variant="danger">{errorText(remove.error)}</Alert>}
          {a.description && <p>{a.description}</p>}
          <dl className="kx-asset-facts">
            {attrs.map(([k, v]) => (
              <div key={k}>
                <dt>{k}</dt>
                <dd>{v}</dd>
              </div>
            ))}
            <div>
              <dt>Changed</dt>
              <dd>
                {new Date(a.updated).toLocaleString()} by {a.by}
              </dd>
            </div>
          </dl>
          {a.children.length > 0 && (
            <div className="d-flex flex-wrap gap-1">
              {a.children.map((c) => (
                <button key={c.id} type="button" className="kx-chip kx-chip-btn" onClick={() => onSelect(c.id)}>
                  {c.name} <span className="text-secondary">· {levels.get(c.level)?.label ?? c.level}</span>
                </button>
              ))}
            </div>
          )}
        </Card.Body>
      </Card>
      <Card>
        <Card.Header>
          <Card.Title className="me-auto mb-0">Live values</Card.Title>
          <Form.Check
            type="switch"
            id="values-below"
            label="Include assets below"
            checked={below}
            onChange={(e) => setBelow(e.target.checked)}
          />
        </Card.Header>
        {values.isError && <Alert variant="danger" className="m-3">{errorText(values.error)}</Alert>}
        {values.data?.length === 0 && (
          <Card.Body className="text-secondary">
            No series are bound{below ? ' here or below' : ' to this asset'}.{' '}
            {canEdit && 'Edit the asset to bind metrics.'}
          </Card.Body>
        )}
        {(values.data?.length ?? 0) > 0 && (
          <Table responsive size="sm" className="card-table table-vcenter mb-0">
            <thead>
              <tr>
                {below && <th>Asset</th>}
                <th>Binding</th>
                <th>Series</th>
                <th className="text-end">Value</th>
                <th>When</th>
              </tr>
            </thead>
            <tbody>
              {values.data!.map((v) => (
                <tr key={`${v.asset}/${v.binding}`}>
                  {below && <td className="text-secondary small">{v.path}</td>}
                  <td className="fw-semibold">{v.binding}</td>
                  <td>
                    <Link to={queryLink(v.metric, v.tags)} className="font-monospace small">
                      {v.metric}
                    </Link>
                    {tagText(v.tags) && <div className="small text-secondary">{tagText(v.tags)}</div>}
                  </td>
                  <td className="text-end kx-num">
                    {v.forbidden ? (
                      <span className="text-secondary">no access</span>
                    ) : v.latest ? (
                      <>
                        {formatValue(v.latest.value)} {v.unit}
                        {v.latest.quality !== 'good' && (
                          <Badge bg={v.latest.quality === 'bad' ? 'danger-lt' : 'warning-lt'} className="ms-1">
                            {v.latest.quality}
                          </Badge>
                        )}
                      </>
                    ) : (
                      <span className="text-secondary">no recent value</span>
                    )}
                  </td>
                  <td className="text-secondary small">{v.latest ? ago(v.latest.timestamp) : ''}</td>
                </tr>
              ))}
            </tbody>
          </Table>
        )}
      </Card>
    </>
  )
}

// ---------------------------------------------------------------- form

interface BindingRow {
  name: string
  metric: string
  tags: string
  unit: string
}

const toRow = (b: Binding): BindingRow => ({ name: b.name, metric: b.metric, tags: tagText(b.tags), unit: b.unit ?? '' })

function AssetForm({
  asset,
  parent: initialParent,
  assets,
  onDone,
}: {
  asset?: Asset
  parent?: Asset
  assets: Asset[]
  onDone: (id?: string) => void
}) {
  const client = useQueryClient()
  const levels = useLevels()
  const metrics = useQuery({ queryKey: ['metric-names'], queryFn: api.metricNames, staleTime: 60_000 })
  const [name, setName] = useState(asset?.name ?? '')
  const [parent, setParent] = useState<string>(asset?.parent ?? initialParent?.id ?? '')
  const parentAsset = assets.find((a) => a.id === parent)
  const allowed = parentAsset ? (levels.byId.get(parentAsset.level)?.children ?? []) : levels.list.map((l) => l.id)
  const [level, setLevel] = useState<string>(asset?.level ?? allowed[0] ?? 'site')
  const [description, setDescription] = useState(asset?.description ?? '')
  const [attrs, setAttrs] = useState<[string, string][]>(Object.entries(asset?.attributes ?? {}))
  const [bindings, setBindings] = useState<BindingRow[]>((asset?.bindings ?? []).map(toRow))

  // An asset cannot move below itself or anything below it.
  const movable = useMemo(() => {
    if (!asset) return assets
    const below = new Set([asset.id])
    let grew = true
    while (grew) {
      grew = false
      for (const a of assets) {
        if (a.parent && below.has(a.parent) && !below.has(a.id)) {
          below.add(a.id)
          grew = true
        }
      }
    }
    return assets.filter((a) => !below.has(a.id))
  }, [asset, assets])

  const save = useMutation({
    mutationFn: () => {
      const body: AssetInput = {
        name: name.trim(),
        level,
        parent: parent || null,
        description: description.trim(),
        attributes: Object.fromEntries(attrs.filter(([k]) => k.trim()).map(([k, v]) => [k.trim(), v])),
        bindings: bindings
          .filter((b) => b.name.trim() && b.metric.trim())
          .map((b) => ({ name: b.name.trim(), metric: b.metric.trim(), tags: parseTags(b.tags), unit: b.unit.trim() })),
      }
      return asset ? api.updateAsset(asset.id, body) : api.createAsset(body)
    },
    onSuccess: async (a) => {
      await client.invalidateQueries({ queryKey: ['assets'] })
      await client.invalidateQueries({ queryKey: ['asset', a.id] })
      await client.invalidateQueries({ queryKey: ['asset-values', a.id] })
      onDone(a.id)
    },
  })
  const setBinding = (i: number, patch: Partial<BindingRow>) =>
    setBindings((list) => list.map((b, j) => (j === i ? { ...b, ...patch } : b)))

  return (
    <Card>
      <Card.Header>
        <Card.Title className="me-auto mb-0">
          {asset ? `Edit ${asset.name}` : initialParent ? `New asset below ${initialParent.name}` : 'New top-level asset'}
        </Card.Title>
        <Button size="sm" variant="ghost-secondary" title="Close" onClick={() => onDone()}>
          <IconX size={16} />
        </Button>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <div className="kx-form-grid">
            <Form.Group controlId="kx-asset-f1">
              <Form.Label>Name</Form.Label>
              <Form.Control value={name} onChange={(e) => setName(e.target.value)} required maxLength={256} />
            </Form.Group>
            <Form.Group controlId="kx-asset-f2">
              <HelpLabel topic="assetLevel">ISA-95 level</HelpLabel>
              <Select value={level} onChange={(e) => setLevel(e.target.value)}>
                {levels.list.map((l) => (
                  <option key={l.id} value={l.id} disabled={!allowed.includes(l.id)}>
                    {l.label}
                  </option>
                ))}
              </Select>
              <Form.Text>{levels.byId.get(level)?.description}</Form.Text>
            </Form.Group>
            <Form.Group controlId="kx-asset-f3">
              <Form.Label>Parent</Form.Label>
              <Select value={parent} onChange={(e) => setParent(e.target.value)}>
                <option value="">None (top level)</option>
                {movable.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.path}
                  </option>
                ))}
              </Select>
            </Form.Group>
            <Form.Group controlId="kx-asset-f4" className="kx-span-all">
              <Form.Label>Description</Form.Label>
              <Form.Control value={description} onChange={(e) => setDescription(e.target.value)} maxLength={4096} />
            </Form.Group>
          </div>

          <FormList
            title="Attributes"
            hint="Free facts such as vendor, serial number or capacity."
            onAdd={() => setAttrs((a) => [...a, ['', '']])}
          >
            {attrs.map(([k, v], i) => (
              <div key={i} className="kx-row-inputs">
                <Form.Control
                  size="sm"
                  placeholder="Name"
                  value={k}
                  onChange={(e) => setAttrs((a) => a.map((x, j) => (j === i ? [e.target.value, x[1]] : x)))}
                  aria-label="Attribute name"
                />
                <Form.Control
                  size="sm"
                  placeholder="Value"
                  value={v}
                  onChange={(e) => setAttrs((a) => a.map((x, j) => (j === i ? [x[0], e.target.value] : x)))}
                  aria-label="Attribute value"
                />
                <Button size="sm" variant="ghost-danger" onClick={() => setAttrs((a) => a.filter((_, j) => j !== i))}>
                  <IconX size={14} />
                </Button>
              </div>
            ))}
          </FormList>

          <FormList
            title="Bound series"
            help="boundSeries"
            hint="What measures this asset: a name such as temperature, the metric, and tags (zone=2) to pick its series."
            onAdd={() => setBindings((b) => [...b, { name: '', metric: '', tags: '', unit: '' }])}
          >
            <datalist id="kx-metric-names">
              {metrics.data?.slice(0, 5000).map((m) => <option key={m} value={m} />)}
            </datalist>
            {bindings.map((b, i) => (
              <div key={i} className="kx-row-inputs kx-binding-inputs">
                <Form.Control
                  size="sm"
                  placeholder="Name"
                  value={b.name}
                  onChange={(e) => setBinding(i, { name: e.target.value })}
                  aria-label="Binding name"
                />
                <Form.Control
                  size="sm"
                  placeholder="Metric"
                  list="kx-metric-names"
                  value={b.metric}
                  onChange={(e) => setBinding(i, { metric: e.target.value })}
                  aria-label="Metric"
                  className="font-monospace"
                />
                <Form.Control
                  size="sm"
                  placeholder="tag=value, ..."
                  value={b.tags}
                  onChange={(e) => setBinding(i, { tags: e.target.value })}
                  aria-label="Tags"
                />
                <Form.Control
                  size="sm"
                  placeholder="Unit"
                  value={b.unit}
                  onChange={(e) => setBinding(i, { unit: e.target.value })}
                  aria-label="Unit"
                />
                <Button
                  size="sm"
                  variant="ghost-danger"
                  onClick={() => setBindings((list) => list.filter((_, j) => j !== i))}
                >
                  <IconX size={14} />
                </Button>
              </div>
            ))}
          </FormList>

          {save.isError && <Alert variant="danger">{errorText(save.error)}</Alert>}
          <div className="d-flex gap-2">
            <Button type="submit" disabled={save.isPending || !name.trim()}>
              {asset ? 'Save' : 'Create'}
            </Button>
            <Button variant="secondary" onClick={() => onDone()}>
              Cancel
            </Button>
          </div>
        </Form>
      </Card.Body>
    </Card>
  )
}

function FormList({
  title,
  help,
  hint,
  onAdd,
  children,
}: {
  title: string
  help?: HelpTopic
  hint: string
  onAdd: () => void
  children: ReactNode
}) {
  return (
    <fieldset className="mb-3">
      <div className="d-flex align-items-center">
        <div className="kx-help-label mb-0 me-auto">
          <legend className="form-label mb-0">{title}</legend>
          {help && <Help topic={help} />}
        </div>
        <Button size="sm" variant="ghost-primary" onClick={onAdd}>
          <IconPlus size={14} className="me-1" />
          Add
        </Button>
      </div>
      <div className="form-hint mb-2">{hint}</div>
      {children}
    </fieldset>
  )
}

// ---------------------------------------------------------------- bindings

export function BindingsPage() {
  const assets = useAssets()
  const [filter, setFilter] = useState('')
  const rows = useMemo(() => {
    const f = filter.trim().toLowerCase()
    return (assets.data ?? [])
      .flatMap((a) => a.bindings.map((b) => ({ a, b })))
      .filter(
        ({ a, b }) =>
          !f ||
          a.path.toLowerCase().includes(f) ||
          b.metric.toLowerCase().includes(f) ||
          b.name.toLowerCase().includes(f) ||
          tagText(b.tags).toLowerCase().includes(f),
      )
  }, [assets.data, filter])
  return (
    <>
      <SubPageHeader title="Bound series" help="boundSeries">
        Every metric bound to an asset. Find which equipment a metric belongs to, or which series describe an asset.
      </SubPageHeader>
      <Card>
        <Card.Header>
          <InputGroup size="sm" style={{ maxWidth: 360 }}>
            <InputGroup.Text>
              <IconSearch size={14} />
            </InputGroup.Text>
            <Form.Control
              placeholder="Filter by asset, metric or tag"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              aria-label="Filter bindings"
            />
          </InputGroup>
          <span className="ms-auto text-secondary small">{rows.length} bindings</span>
        </Card.Header>
        {assets.isError && <Alert variant="danger" className="m-3">{errorText(assets.error)}</Alert>}
        <Table responsive hover size="sm" className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Asset</th>
              <th>Binding</th>
              <th>Metric</th>
              <th>Tags</th>
              <th>Unit</th>
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 && (
              <tr>
                <td colSpan={5} className="text-secondary">
                  {assets.data?.length ? 'No bindings match.' : 'No assets yet.'}{' '}
                  <Link to="/assets">Open the asset tree</Link> to bind series.
                </td>
              </tr>
            )}
            {rows.map(({ a, b }) => (
              <tr key={`${a.id}/${b.name}`}>
                <td>
                  <Link to={`/assets?asset=${encodeURIComponent(a.id)}`}>{a.path}</Link>
                </td>
                <td className="fw-semibold">{b.name}</td>
                <td className="font-monospace small">{b.metric}</td>
                <td className="small text-secondary">{tagText(b.tags) || 'all series'}</td>
                <td>{b.unit}</td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Card>
    </>
  )
}

// ---------------------------------------------------------------- compression

const MODE_LABEL: Record<CompressionMode, string> = { deadband: 'Deadband', swinging_door: 'Swinging door' }

function interval(ms?: number | null) {
  if (!ms) return 'no limit'
  if (ms % 3_600_000 === 0) return `${ms / 3_600_000} h`
  if (ms % 60_000 === 0) return `${ms / 60_000} min`
  return `${ms / 1000} s`
}

const ratio = (r?: number | null) => (r == null ? '–' : `${r.toFixed(r >= 10 ? 0 : 1)} : 1`)

function Kpi({ label, help, value, note }: { label: string; help?: HelpTopic; value: ReactNode; note?: ReactNode }) {
  return (
    <div className="kx-glass kx-panel kx-kpi-sm">
      <div className="kx-kpi-label d-flex align-items-center gap-2">
        {label} {help && <Help topic={help} />}
      </div>
      <div className="kx-display kx-num kx-kpi-sm-value">{value}</div>
      {note && <div className="kx-kpi-note">{note}</div>}
    </div>
  )
}

export function CompressionPage() {
  const auth = useAuth()
  const client = useQueryClient()
  const rules = useQuery({ queryKey: ['compression'], queryFn: api.compressionRules })
  const stats = useQuery({ queryKey: ['compression-stats'], queryFn: api.compressionStats, refetchInterval: 10_000 })
  const [editing, setEditing] = useState<CompressionRule | null>(null)
  const refresh = () =>
    Promise.all([
      client.invalidateQueries({ queryKey: ['compression'] }),
      client.invalidateQueries({ queryKey: ['compression-stats'] }),
    ])
  const remove = useMutation({ mutationFn: api.deleteCompressionRule, onSuccess: refresh })
  const s = stats.data
  const perMetric = new Map((s?.metrics ?? []).map((m) => [m.metric, m]))
  return (
    <>
      <SubPageHeader title="Compression rules" help="compression">
        Drop values that add nothing within an error band you choose, as they arrive. Deadband keeps a value when it
        moves more than the deviation; swinging door keeps the corners of the curve.
      </SubPageHeader>
      <div className="kx-kpi-row">
        <Kpi label="Received" value={s?.received.toLocaleString() ?? '–'} note="since the server started" />
        <Kpi label="Stored" value={s?.stored.toLocaleString() ?? '–'} />
        <Kpi label="Ratio" help="compressionStats" value={ratio(s?.ratio)} note="received : stored" />
        <Kpi label="Held in memory" value={s?.held.toLocaleString() ?? '–'} note={`${s?.series ?? 0} series tracked`} />
        <Kpi
          label="Status"
          value={s ? (s.enabled ? 'On' : 'Off') : '–'}
          note={
            s?.untracked ? `${s.untracked.toLocaleString()} values over the series limit` : <Link to="/settings/compression">Settings</Link>
          }
        />
      </div>
      <div className="kx-split">
        <Card className="kx-split-main">
          <Table responsive hover className="card-table table-vcenter mb-0">
            <thead>
              <tr>
                <th>Metric</th>
                <th>Mode</th>
                <th className="text-end">Deviation</th>
                <th>Store at least every</th>
                <th className="text-end">Ratio</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {rules.isError && (
                <tr>
                  <td colSpan={6} className="text-danger">
                    {errorText(rules.error)}
                  </td>
                </tr>
              )}
              {rules.data?.rules.length === 0 && (
                <tr>
                  <td colSpan={6} className="text-secondary">
                    No rules: every value is stored as it comes.
                  </td>
                </tr>
              )}
              {rules.data?.rules.map((r) => {
                const m = perMetric.get(r.metric)
                return (
                  <tr
                    key={r.metric}
                    onClick={() => auth.isAdmin && setEditing(r)}
                    className={editing?.metric === r.metric ? 'table-active' : undefined}
                    style={auth.isAdmin ? { cursor: 'pointer' } : undefined}
                  >
                    <td>
                      <span className="font-monospace">{r.metric}</span>
                      {r.note && <div className="small text-secondary">{r.note}</div>}
                    </td>
                    <td>{MODE_LABEL[r.mode]}</td>
                    <td className="text-end kx-num">{r.deviation}</td>
                    <td>{interval(r.max_interval_ms)}</td>
                    <td className="text-end kx-num" title={m ? `${m.received} in, ${m.stored} stored` : undefined}>
                      {r.metric.endsWith('*') ? <span className="text-secondary small">per metric</span> : ratio(m?.ratio)}
                    </td>
                    <td className="text-end">
                      {auth.isAdmin && (
                        <Button
                          size="sm"
                          variant="ghost-danger"
                          title="Remove the rule"
                          onClick={(e) => {
                            e.stopPropagation()
                            remove.mutate(r.metric)
                          }}
                        >
                          <IconTrash size={16} />
                        </Button>
                      )}
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </Table>
          {remove.isError && <Alert variant="danger" className="m-3">{errorText(remove.error)}</Alert>}
        </Card>
        <div className="kx-split-side">
          {auth.isAdmin ? (
            <RuleForm key={editing?.metric ?? 'new'} rule={editing} onDone={() => setEditing(null)} refresh={refresh} />
          ) : (
            <Card>
              <Card.Body className="text-secondary">Only an administrator can change compression rules.</Card.Body>
            </Card>
          )}
          {auth.isAdmin && <CompressExisting rules={rules.data?.rules ?? []} />}
          <Card>
            <Card.Body className="small text-secondary">
              Rules apply to values written through the API and connectors, not to imports or roll-ups. A prefix such as{' '}
              <code>plant1.*</code> covers every metric under it; the longest match wins.{' '}
              <Link to="/assets/preview">Try a rule</Link> on stored data before you add it.
            </Card.Body>
          </Card>
        </div>
      </div>
    </>
  )
}

const DAY_MS = 24 * 3600 * 1000
const dateInput = (ms: number) => new Date(ms).toISOString().slice(0, 10)

/** Apply a rule to data already stored, as a background job: count first, then delete. */
function CompressExisting({ rules }: { rules: CompressionRule[] }) {
  const [metric, setMetric] = useState('')
  const [from, setFrom] = useState(() => dateInput(Date.now() - 365 * DAY_MS))
  const [to, setTo] = useState(() => dateInput(Date.now()))
  const [jobId, setJobId] = useState<string | null>(null)
  const rule = rules.find((r) => r.metric === metric) ?? rules[0]
  const start = useMutation({
    mutationFn: (dryRun: boolean) =>
      api.startJob({
        type: 'compress',
        metrics: [rule.metric],
        start: Date.parse(from),
        end: Math.min(Date.parse(to) + DAY_MS - 1, Date.now() - 11 * 60_000),
        rule,
        dry_run: dryRun,
      }),
    onSuccess: (j) => setJobId(j.id),
  })
  const job = useQuery({
    queryKey: ['jobs', jobId],
    queryFn: api.jobs,
    enabled: jobId !== null,
    // Until this job has finished.
    refetchInterval: (q) => {
      const status = q.state.data?.find((j) => j.id === jobId)?.status
      return status === 'succeeded' || status === 'failed' || status === 'cancelled' ? false : 2000
    },
  })
  const j = job.data?.find((x) => x.id === jobId)
  const summary = j?.summary as { read?: number; kept?: number; deleted?: number; dry_run?: boolean } | undefined
  const busy = j?.status === 'queued' || j?.status === 'running'
  if (!rules.length) return null
  return (
    <Card>
      <Card.Header className="gap-2">
        Compress existing data <Help topic="compressionExisting" />
      </Card.Header>
      <Card.Body className="d-flex flex-column gap-2">
        <div className="small text-secondary">
          Apply a rule to points already stored. Only points between two kept ones are deleted, so stopping early leaves
          no gaps. Cassandra frees the space after compaction.
        </div>
        <Select size="sm" value={rule?.metric} onChange={(e) => setMetric(e.target.value)}>
          {rules.map((r) => (
            <option key={r.metric} value={r.metric}>
              {r.metric} ({MODE_LABEL[r.mode]}, ±{r.deviation})
            </option>
          ))}
        </Select>
        <InputGroup size="sm">
          <InputGroup.Text>From</InputGroup.Text>
          <Form.Control type="date" value={from} onChange={(e) => setFrom(e.target.value)} />
          <InputGroup.Text>to</InputGroup.Text>
          <Form.Control type="date" value={to} onChange={(e) => setTo(e.target.value)} />
        </InputGroup>
        <div className="d-flex gap-2">
          <Button size="sm" variant="outline-primary" disabled={busy || start.isPending} onClick={() => start.mutate(true)}>
            Count first
          </Button>
          <Button
            size="sm"
            variant="danger"
            disabled={busy || start.isPending}
            onClick={() => {
              if (window.confirm(`Delete the points of ${rule.metric} that the rule would not keep, from ${from} to ${to}? This cannot be undone.`))
                start.mutate(false)
            }}
          >
            Compress
          </Button>
        </div>
        {start.isError && <Alert variant="danger" className="mb-0 py-1 small">{errorText(start.error)}</Alert>}
        {j && (
          <div className="small">
            {busy && <>Running: {j.progress.points.toLocaleString()} points read…</>}
            {j.status === 'failed' && <span className="text-danger">{j.error}</span>}
            {j.status === 'succeeded' && summary && (
              <>
                {summary.dry_run ? 'Would delete' : 'Deleted'} <strong>{(summary.deleted ?? 0).toLocaleString()}</strong> of{' '}
                {(summary.read ?? 0).toLocaleString()} points; {(summary.kept ?? 0).toLocaleString()} kept.
              </>
            )}{' '}
            <Link to="/jobs">Jobs</Link>
          </div>
        )}
      </Card.Body>
    </Card>
  )
}

function RuleForm({
  rule,
  onDone,
  refresh,
}: {
  rule: CompressionRule | null
  onDone: () => void
  refresh: () => Promise<unknown>
}) {
  const [metric, setMetric] = useState(rule?.metric ?? '')
  const [mode, setMode] = useState<CompressionMode>(rule?.mode ?? 'swinging_door')
  const [deviation, setDeviation] = useState(String(rule?.deviation ?? ''))
  const [maxMin, setMaxMin] = useState(rule?.max_interval_ms ? String(rule.max_interval_ms / 60_000) : '60')
  const [note, setNote] = useState(rule?.note ?? '')
  const save = useMutation({
    mutationFn: () =>
      api.putCompressionRule({
        metric: metric.trim(),
        mode,
        deviation: Number(deviation),
        max_interval_ms: Math.round(Number(maxMin || 0) * 60_000),
        note: note.trim(),
      }),
    onSuccess: async () => {
      await refresh()
      onDone()
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title className="me-auto mb-0">{rule ? `Change ${rule.metric}` : 'Add a rule'}</Card.Title>
        {rule && (
          <Button size="sm" variant="ghost-secondary" title="Close" onClick={onDone}>
            <IconX size={16} />
          </Button>
        )}
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <Form.Group controlId="kx-asset-f5" className="mb-2">
            <HelpLabel topic="compressionMetric">Metric or prefix</HelpLabel>
            <Form.Control
              className="font-monospace"
              placeholder="line1.oven.temp or line1.*"
              value={metric}
              onChange={(e) => setMetric(e.target.value)}
              disabled={!!rule}
              required
            />
          </Form.Group>
          <Form.Group controlId="kx-asset-f6" className="mb-2">
            <HelpLabel topic="compressionMode">Mode</HelpLabel>
            <Select value={mode} onChange={(e) => setMode(e.target.value as CompressionMode)}>
              <option value="swinging_door">Swinging door (read back as lines)</option>
              <option value="deadband">Deadband (read back as steps)</option>
            </Select>
            <Form.Text>
              {mode === 'deadband'
                ? 'For values that jump and then stay: set points, speeds, valve positions.'
                : 'For values that drift: temperature, level, pressure, flow.'}
            </Form.Text>
          </Form.Group>
          <Form.Group controlId="kx-asset-f7" className="mb-2">
            <HelpLabel topic="compressionDeviation">Deviation</HelpLabel>
            <Form.Control
              type="number"
              step="any"
              min={0}
              value={deviation}
              onChange={(e) => setDeviation(e.target.value)}
              required
            />
            <Form.Text>In the metric's own unit; often the sensor's accuracy.</Form.Text>
          </Form.Group>
          <Form.Group controlId="kx-asset-f8" className="mb-2">
            <HelpLabel topic="compressionInterval">Store at least every</HelpLabel>
            <InputGroup>
              <Form.Control type="number" min={0} step="any" value={maxMin} onChange={(e) => setMaxMin(e.target.value)} />
              <InputGroup.Text>minutes</InputGroup.Text>
            </InputGroup>
            <Form.Text>0 for no limit.</Form.Text>
          </Form.Group>
          <Form.Group controlId="kx-asset-f9" className="mb-3">
            <Form.Label>Note</Form.Label>
            <Form.Control value={note} onChange={(e) => setNote(e.target.value)} placeholder="Why this band" />
          </Form.Group>
          {save.isError && <Alert variant="danger">{errorText(save.error)}</Alert>}
          <Button type="submit" disabled={save.isPending || !metric.trim() || deviation === ''}>
            {rule ? 'Save' : 'Add rule'}
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

// ---------------------------------------------------------------- preview

const RANGES = [
  { label: 'Last hour', ms: 3_600_000 },
  { label: 'Last 6 hours', ms: 6 * 3_600_000 },
  { label: 'Last day', ms: 86_400_000 },
  { label: 'Last week', ms: 7 * 86_400_000 },
]

/** The kept values read back the way the mode promises, at every original timestamp. */
function readBack(original: [number, number][], kept: [number, number][], mode: CompressionMode): (number | null)[] {
  let k = 0
  return original.map(([t]) => {
    while (k + 1 < kept.length && kept[k + 1][0] <= t) k++
    const a = kept[k]
    if (!a || t < a[0]) return null
    const b = kept[k + 1]
    if (mode === 'deadband' || !b || a[0] === t) return a[1]
    return a[1] + ((b[1] - a[1]) * (t - a[0])) / (b[0] - a[0])
  })
}

export function PreviewPage() {
  const metrics = useQuery({ queryKey: ['metric-names'], queryFn: api.metricNames, staleTime: 60_000 })
  const [metric, setMetric] = useState('')
  const [tags, setTags] = useState('')
  const [mode, setMode] = useState<CompressionMode>('swinging_door')
  const [deviation, setDeviation] = useState('0.5')
  const [range, setRange] = useState(RANGES[0].ms)
  const run = useMutation({
    mutationFn: () =>
      api.compressionPreview({
        metric: metric.trim(),
        mode,
        deviation: Number(deviation),
        tags: parseTags(tags),
        start_absolute: Date.now() - range,
      }),
  })
  return (
    <>
      <SubPageHeader title="Try a rule" help="compressionTry">
        Run a rule over data already stored and see what it would keep. Nothing is changed.
      </SubPageHeader>
      <Card className="kx-preview-form">
        <Card.Body>
          <Form
            className="kx-preview-grid"
            onSubmit={(e) => {
              e.preventDefault()
              run.mutate()
            }}
          >
            <Form.Group controlId="kx-asset-f10">
              <Form.Label>Metric</Form.Label>
              <Form.Control
                className="font-monospace"
                list="kx-preview-metrics"
                value={metric}
                onChange={(e) => setMetric(e.target.value)}
                required
              />
              <datalist id="kx-preview-metrics">
                {metrics.data?.slice(0, 5000).map((m) => <option key={m} value={m} />)}
              </datalist>
            </Form.Group>
            <Form.Group controlId="kx-asset-f11">
              <Form.Label>Tags</Form.Label>
              <Form.Control placeholder="tag=value, ..." value={tags} onChange={(e) => setTags(e.target.value)} />
            </Form.Group>
            <Form.Group controlId="kx-asset-f12">
              <HelpLabel topic="compressionMode">Mode</HelpLabel>
              <Select value={mode} onChange={(e) => setMode(e.target.value as CompressionMode)}>
                <option value="swinging_door">Swinging door</option>
                <option value="deadband">Deadband</option>
              </Select>
            </Form.Group>
            <Form.Group controlId="kx-asset-f13">
              <HelpLabel topic="compressionDeviation">Deviation</HelpLabel>
              <Form.Control type="number" step="any" min={0} value={deviation} onChange={(e) => setDeviation(e.target.value)} />
            </Form.Group>
            <Form.Group controlId="kx-asset-f14">
              <Form.Label>Range</Form.Label>
              <Select value={range} onChange={(e) => setRange(Number(e.target.value))}>
                {RANGES.map((r) => (
                  <option key={r.ms} value={r.ms}>
                    {r.label}
                  </option>
                ))}
              </Select>
            </Form.Group>
            <div className="d-flex align-items-end">
              <Button type="submit" disabled={run.isPending || !metric.trim()}>
                {run.isPending ? 'Running…' : 'Try it'}
              </Button>
            </div>
          </Form>
        </Card.Body>
      </Card>
      {run.isError && <Alert variant="danger">{errorText(run.error)}</Alert>}
      {run.data && <PreviewResult result={run.data} mode={mode} />}
      {!run.data && !run.isError && (
        <div className="kx-glass kx-panel kx-empty kx-preview-chart">Pick a metric and a band, then try it.</div>
      )}
    </>
  )
}

function PreviewResult({ result, mode }: { result: CompressionPreviewResult; mode: CompressionMode }) {
  const original = result.sample.original as [number, number][]
  const kept = result.sample.kept as [number, number][]
  const data = useMemo((): [number[], ...(number | null)[][]] => {
    const xs = original.map(([t]) => t / 1000)
    const keptAt = new Map(kept.map(([t, v]) => [t, v]))
    return [
      xs,
      original.map(([, v]) => (typeof v === 'number' ? v : null)),
      readBack(original, kept, mode),
      original.map(([t]) => keptAt.get(t) ?? null),
    ]
  }, [original, kept, mode])
  const series = useMemo(
    () => [{ label: 'Original' }, { label: 'Read back', dash: true }, { label: 'Kept values', dots: true }],
    [],
  )
  return (
    <>
      <div className="kx-kpi-row">
        <Kpi label="Series" value={result.series} />
        <Kpi label="Values" value={result.received.toLocaleString()} />
        <Kpi label="Kept" value={result.stored.toLocaleString()} />
        <Kpi label="Ratio" value={ratio(result.ratio)} />
        <Kpi
          label="Saved"
          value={result.received ? `${Math.round((1 - result.stored / result.received) * 100)} %` : '–'}
          note="of the values"
        />
      </div>
      <div className="kx-glass kx-panel kx-preview-chart">
        <div className="small text-secondary">
          First series{original.length >= 2000 ? ', first 2,000 values' : ''}: the original, what the rule keeps, and
          how it reads back.
        </div>
        {original.length > 1 ? (
          <TimeChart data={data} series={series} fitY />
        ) : (
          <div className="text-secondary">No values in this range.</div>
        )}
      </div>
    </>
  )
}

// ---------------------------------------------------------------- levels

export function LevelsPage() {
  const levels = useLevels()
  return (
    <>
      <SubPageHeader title="ISA-95 levels" help="assetLevel">
        The equipment hierarchy of ISA-95 (IEC 62264), with the ISA-88 modules below the work units. A child is always
        a deeper level; levels may be skipped.
      </SubPageHeader>
      <Card>
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Level</th>
              <th>What it is</th>
              <th>May hold</th>
            </tr>
          </thead>
          <tbody>
            {levels.list.map((l) => (
              <tr key={l.id}>
                <td style={{ paddingLeft: 12 + l.rank * 14 }}>
                  <span className="kx-level">{l.label}</span>
                </td>
                <td className="text-secondary">{l.description}</td>
                <td className="small">{l.children.map((c) => levels.byId.get(c)?.label ?? c).join(', ') || '–'}</td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Card>
    </>
  )
}
