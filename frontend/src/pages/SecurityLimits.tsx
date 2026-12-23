// Security → Limits: per-user, per-group and per-API-key caps on queries and
// ingest. Nothing is limited until a value is set here.

import { IconGauge } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Alert, Button, Card, Form, Table } from 'react-bootstrap'
import { type LimitRecord, type LimitTargetKind, type LimitValues, api } from '../api/client.ts'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { Select } from '../components/Select.tsx'
import { AdminOnly, Split, errorText } from './Security.tsx'

type Field = keyof LimitValues

const FIELDS: { key: Field; label: string; unit: string; help: string }[] = [
  {
    key: 'max_concurrent_queries',
    label: 'Queries at once',
    unit: 'queries',
    help: 'One more query is refused (429) until one finishes.',
  },
  {
    key: 'max_points_per_query',
    label: 'Points per query',
    unit: 'points',
    help: 'A query reading more is stopped with a clear error.',
  },
  {
    key: 'max_query_seconds',
    label: 'Query time',
    unit: 'seconds',
    help: 'A query running longer is stopped.',
  },
  {
    key: 'ingest_points_per_second',
    label: 'Ingest rate',
    unit: 'points per second',
    help: 'Writes over the rate get 429 with Retry-After; clients retry.',
  },
]

const KIND_LABEL: Record<LimitTargetKind, string> = { user: 'User', group: 'Group', api_key: 'API key' }

const fmt = (n: number | null | undefined) => (n == null ? '—' : n.toLocaleString())

function EditLimits({ records }: { records: LimitRecord[] }) {
  const client = useQueryClient()
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const groups = useQuery({ queryKey: ['groups'], queryFn: api.groups })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const [who, setWho] = useState('')
  const [values, setValues] = useState<Record<Field, string>>({
    max_concurrent_queries: '',
    max_points_per_query: '',
    max_query_seconds: '',
    ingest_points_per_second: '',
  })
  const pick = (w: string) => {
    setWho(w)
    const [kind, ...rest] = w.split(':')
    const name = rest.join(':')
    const r = records.find((x) => x.target.kind === kind && x.target.name === name)
    setValues({
      max_concurrent_queries: r?.max_concurrent_queries?.toString() ?? '',
      max_points_per_query: r?.max_points_per_query?.toString() ?? '',
      max_query_seconds: r?.max_query_seconds?.toString() ?? '',
      ingest_points_per_second: r?.ingest_points_per_second?.toString() ?? '',
    })
  }
  const save = useMutation({
    mutationFn: () => {
      const [kind, ...rest] = who.split(':')
      const num = (s: string) => (s.trim() === '' ? null : Number(s))
      return api.setLimits(kind as LimitTargetKind, rest.join(':'), {
        max_concurrent_queries: num(values.max_concurrent_queries),
        max_points_per_query: num(values.max_points_per_query),
        max_query_seconds: num(values.max_query_seconds),
        ingest_points_per_second: num(values.ingest_points_per_second),
      })
    },
    onSuccess: () => client.invalidateQueries({ queryKey: ['limits'] }),
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title>
          <IconGauge size={18} className="me-1" />
          Set limits
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <Form.Group className="mb-3" controlId="lim-who">
            <Form.Label>For</Form.Label>
            <Select value={who} onChange={(e) => pick(e.target.value)} required>
              <option value="">Choose a user, group or API key…</option>
              <optgroup label="Users">
                {users.data?.map((u) => (
                  <option key={u.name} value={`user:${u.name}`}>
                    {u.name}
                  </option>
                ))}
              </optgroup>
              <optgroup label="Groups">
                {groups.data?.map((g) => (
                  <option key={g.name} value={`group:${g.name}`}>
                    {g.name}
                  </option>
                ))}
              </optgroup>
              <optgroup label="API keys">
                {keys.data?.map((k) => (
                  <option key={k.id} value={`api_key:${k.id}`}>
                    {k.name}
                  </option>
                ))}
              </optgroup>
            </Select>
          </Form.Group>
          {FIELDS.map((f) => (
            <Form.Group className="mb-2" controlId={`lim-${f.key}`} key={f.key}>
              <Form.Label>
                {f.label} <span className="text-secondary small">({f.unit})</span>
              </Form.Label>
              <Form.Control
                type="number"
                min={1}
                step={1}
                placeholder="No limit"
                value={values[f.key]}
                onChange={(e) => setValues({ ...values, [f.key]: e.target.value })}
              />
              <Form.Text>{f.help}</Form.Text>
            </Form.Group>
          ))}
          <Button type="submit" className="w-100 mt-2" disabled={save.isPending || !who}>
            Save
          </Button>
          {save.isError && (
            <Alert variant="danger" className="mt-2 mb-0">
              {errorText(save.error)}
            </Alert>
          )}
          {save.isSuccess && (
            <Alert variant="success" className="mt-2 mb-0 py-2">
              Saved. Every node applies it within seconds.
            </Alert>
          )}
        </Form>
      </Card.Body>
    </Card>
  )
}

export default function LimitsPage() {
  const limits = useQuery({ queryKey: ['limits'], queryFn: api.limits })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const records = limits.data ?? []
  const name = (r: LimitRecord) =>
    r.target.kind === 'api_key' ? (keys.data?.find((k) => k.id === r.target.name)?.name ?? r.target.name) : r.target.name
  return (
    <AdminOnly>
      <SubPageHeader title="Limits" help="securityLimits">
        Keep one user, group or API key from slowing down everyone else. Nothing is limited until you set a value.
        A user's own value wins; otherwise the most generous value of its groups applies. Each server enforces the
        limits on its own traffic. The built-in admin is never limited. Refusals are counted in the{' '}
        <code>kairox_limit_hits_total</code> metric.
      </SubPageHeader>
      <Split side={<EditLimits records={records} />}>
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>For</th>
              {FIELDS.map((f) => (
                <th key={f.key}>{f.label}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {records.length === 0 && (
              <tr>
                <td colSpan={FIELDS.length + 1} className="text-secondary">
                  No limits set: every caller may use the server as much as it needs.
                </td>
              </tr>
            )}
            {records.map((r) => (
              <tr key={`${r.target.kind}:${r.target.name}`}>
                <td>
                  <span className="text-secondary small me-1">{KIND_LABEL[r.target.kind]}</span>
                  {name(r)}
                </td>
                <td>{fmt(r.max_concurrent_queries)}</td>
                <td>{fmt(r.max_points_per_query)}</td>
                <td>{r.max_query_seconds == null ? '—' : `${r.max_query_seconds} s`}</td>
                <td>{r.ingest_points_per_second == null ? '—' : `${fmt(r.ingest_points_per_second)}/s`}</td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Split>
    </AdminOnly>
  )
}
