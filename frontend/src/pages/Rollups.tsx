import { IconCode, IconPlayerPlay, IconRefreshDot, IconTrash } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { useNavigate } from 'react-router'
import { Alert, Button, Card, Col, Form, Row, Table } from 'react-bootstrap'
import { api, ApiError, type RollupTask } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { buildTask, type Unit } from '../rollups/build.ts'
import { HelpLabel } from '../components/Help.tsx'
import { Select } from '../components/Select.tsx'

const UNITS: Unit[] = ['minutes', 'hours', 'days', 'weeks', 'months']
const AGGREGATORS = ['avg', 'twa', 'twa_step', 'sum', 'min', 'max', 'count', 'first', 'last', 'dev', 'percentile']
const LABELS: Record<string, string> = { twa: 'twa (straight lines)', twa_step: 'twa (steps)' }

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))
const every = ({ execution_interval: { value, unit } }: RollupTask) =>
  value === 1 ? `every ${unit.replace(/s$/, '')}` : `every ${value} ${unit}`

function Status({ id }: { id: string }) {
  const s = useQuery({
    queryKey: ['rollup-status', id],
    queryFn: () => api.rollupStatus(id),
    refetchInterval: 30_000,
  })
  if (!s.data) return <span className="text-secondary">not run yet</span>
  const runs = s.data.statuses
  return (
    <>
      {runs[0] ? new Date(runs[0].last_execution_time).toLocaleString() : ''}
      {runs.map((r) => (
        <div key={r.save_as} className={`small ${r.error_message ? 'text-danger' : 'text-secondary'}`}>
          {r.error_message ?? `${r.data_point_count} points → ${r.save_as}`}
        </div>
      ))}
    </>
  )
}

function JsonEditor({ id, task, onDone }: { id: string; task: RollupTask; onDone: () => void }) {
  const [text, setText] = useState(() => {
    const { id: _id, ...rest } = task
    return JSON.stringify(rest, null, 2)
  })
  const save = useMutation({
    mutationFn: () => api.updateRollup(id, JSON.parse(text) as RollupTask),
    onSuccess: onDone,
  })
  return (
    <tr>
      <td colSpan={5}>
        <Form.Control
          as="textarea"
          rows={14}
          className="font-monospace small"
          value={text}
          onChange={(e) => setText(e.target.value)}
          aria-label="Task JSON"
        />
        {save.isError && (
          <Alert variant="danger" className="mt-2 mb-0">
            {errorText(save.error)}
          </Alert>
        )}
        <div className="mt-2 d-flex gap-2">
          <Button size="sm" onClick={() => save.mutate()} disabled={save.isPending}>
            Save
          </Button>
          <Button size="sm" variant="secondary" onClick={onDone}>
            Cancel
          </Button>
          <span className="small text-secondary align-self-center">
            Saving starts the task again from its query's start.
          </span>
        </div>
      </td>
    </tr>
  )
}

function TaskList() {
  const auth = useAuth()
  const client = useQueryClient()
  const list = useQuery({
    queryKey: ['rollups'],
    queryFn: api.rollups,
    refetchInterval: 30_000,
  })
  const refresh = () =>
    client
      .invalidateQueries({ queryKey: ['rollups'] })
      .then(() => client.invalidateQueries({ queryKey: ['rollup-status'] }))
  const [editing, setEditing] = useState<string | null>(null)
  const remove = useMutation({
    mutationFn: api.deleteRollup,
    onSuccess: refresh,
  })
  const run = useMutation({ mutationFn: api.runRollup, onSuccess: refresh })

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconRefreshDot size={18} className="me-1" />
          Roll-up tasks
        </Card.Title>
      </Card.Header>
      <Card.Body>
        {list.isError && <Alert variant="danger">{errorText(list.error)}</Alert>}
        {(run.isError || remove.isError) && <Alert variant="danger">{errorText(run.error ?? remove.error)}</Alert>}
        {list.data?.length === 0 && <p className="text-secondary mb-0">No roll-up tasks yet.</p>}
        {(list.data?.length ?? 0) > 0 && (
          <Table size="sm" responsive className="mb-0">
            <thead>
              <tr>
                <th>Name</th>
                <th>Runs</th>
                <th>Writes</th>
                <th>Last run</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {list.data!.map((t) => {
                const id = t.id ?? ''
                return [
                  <tr key={id}>
                    <td>{t.name}</td>
                    <td>{every(t)}</td>
                    <td>
                      {t.rollups.map((r) => (
                        <div key={r.save_as}>
                          {r.save_as}
                          <span className="small text-secondary">
                            {' '}
                            from {r.query.metrics.map((m) => m.name).join(', ')}
                          </span>
                        </div>
                      ))}
                    </td>
                    <td>
                      <Status id={id} />
                    </td>
                    <td className="text-end text-nowrap">
                      {auth.isAdmin && (
                        <>
                          <Button size="sm" variant="ghost-primary" title="Run now" onClick={() => run.mutate(id)}>
                            <IconPlayerPlay size={16} />
                          </Button>
                          <Button size="sm" variant="ghost-secondary" title="Edit JSON" onClick={() => setEditing(id)}>
                            <IconCode size={16} />
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost-danger"
                            title="Delete task"
                            onClick={() =>
                              confirm(`Delete the roll-up "${t.name}"? Data it wrote stays.`) && remove.mutate(id)
                            }
                          >
                            <IconTrash size={16} />
                          </Button>
                        </>
                      )}
                    </td>
                  </tr>,
                  editing === id && (
                    <JsonEditor
                      key={`${id}-edit`}
                      id={id}
                      task={t}
                      onDone={() => {
                        setEditing(null)
                        void refresh()
                      }}
                    />
                  ),
                ]
              })}
            </tbody>
          </Table>
        )}
      </Card.Body>
    </Card>
  )
}

function CreateForm() {
  const client = useQueryClient()
  const metrics = useQuery({
    queryKey: ['metricnames'],
    queryFn: api.metricNames,
  })
  const [f, setF] = useState({
    name: '',
    intervalValue: 1,
    intervalUnit: 'hours' as Unit,
    metric: '',
    saveAs: '',
    aggregator: 'avg',
    groupTags: '',
  })
  const set = (k: keyof typeof f) => (e: { target: { value: string } }) =>
    setF({
      ...f,
      [k]: k === 'intervalValue' ? Number(e.target.value) : e.target.value,
    })
  const navigate = useNavigate()
  const create = useMutation({
    mutationFn: () => api.createRollup(buildTask(f)),
    onSuccess: () => {
      setF({ ...f, name: '', saveAs: '' })
      navigate('/rollups')
      return client.invalidateQueries({ queryKey: ['rollups'] })
    },
  })
  const saveAsHint = f.metric ? `${f.metric}.${f.aggregator}_${f.intervalValue}${f.intervalUnit[0]}` : ''

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>New roll-up</Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          On every interval KairoX aggregates the metric into buckets of that interval and writes them to a new metric,
          tagged <code>saved_from</code>. Group by tags to keep one series per tag value. For anything more, create the
          task and edit its JSON, or post it to <code>/api/v1/rollups</code>.
        </p>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Row className="g-2">
            <Col md={4}>
              <Form.Label>Name</Form.Label>
              <Form.Control value={f.name} onChange={set('name')} required />
            </Col>
            <Col md={4}>
              <Form.Label>Metric</Form.Label>
              <Form.Control value={f.metric} onChange={set('metric')} list="rollup-metrics" required />
              <datalist id="rollup-metrics">
                {metrics.data?.map((m) => (
                  <option key={m} value={m} />
                ))}
              </datalist>
            </Col>
            <Col md={4}>
              <HelpLabel topic="rollupSaveAs">Save as</HelpLabel>
              <Form.Control value={f.saveAs} onChange={set('saveAs')} placeholder={saveAsHint} required />
            </Col>
            <Col md={3}>
              <HelpLabel topic="rollupAggregator">Aggregator</HelpLabel>
              <Select value={f.aggregator} onChange={set('aggregator')}>
                {AGGREGATORS.map((a) => (
                  <option key={a} value={a}>
                    {LABELS[a] ?? a}
                  </option>
                ))}
              </Select>
            </Col>
            <Col md={2}>
              <HelpLabel topic="rollupEvery">Every</HelpLabel>
              <Form.Control type="number" min={1} value={f.intervalValue} onChange={set('intervalValue')} />
            </Col>
            <Col md={3}>
              <Form.Label>&nbsp;</Form.Label>
              <Select value={f.intervalUnit} onChange={set('intervalUnit')} aria-label="Interval unit">
                {UNITS.map((u) => (
                  <option key={u}>{u}</option>
                ))}
              </Select>
            </Col>
            <Col md={4}>
              <HelpLabel topic="rollupGroupBy">Group by tags</HelpLabel>
              <Form.Control value={f.groupTags} onChange={set('groupTags')} placeholder="host, site" />
            </Col>
          </Row>
          {create.isError && (
            <Alert variant="danger" className="mt-3 mb-0">
              {errorText(create.error)}
            </Alert>
          )}
          <Button type="submit" className="mt-3" disabled={create.isPending}>
            Create roll-up
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

/** Sub-pages of the Rollups section; App.tsx mounts them under SectionLayout. */
export function RollupsPage() {
  return (
    <>
      <SubPageHeader title="Rollups" help="rollups">
        Queries that run on a timer and keep a smaller, aggregated copy of your data, compatible with KairosDB's
        roll-up tasks.
      </SubPageHeader>
      <TaskList />
    </>
  )
}

export function NewRollupPage() {
  return (
    <>
      <SubPageHeader title="New roll-up" help="rollups">Pick a metric, an aggregation and how often it runs.</SubPageHeader>
      <CreateForm />
    </>
  )
}
