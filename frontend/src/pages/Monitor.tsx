import { IconAlertTriangle, IconBellCheck, IconHistory, IconAdjustments } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Alert as Notice, Badge, Button, Card, Form, Table } from 'react-bootstrap'
import { api, ApiError, type Alert, type AlertReading, type AlertRule } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { Help } from '../components/Help.tsx'

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))
const when = (ms?: number | null) => (ms ? new Date(ms).toLocaleString() : '')

/** What each reading means, its unit, and whether it has a threshold. */
const READINGS: Record<AlertReading, { label: string; unit: string; threshold: boolean }> = {
  disk_percent: { label: 'Disk used', unit: '%', threshold: true },
  memory_percent: { label: 'Memory used', unit: '%', threshold: true },
  cpu_percent: { label: 'CPU busy', unit: '%', threshold: true },
  wal_backlog: { label: 'Records waiting to be stored (WAL)', unit: 'records', threshold: true },
  storage_down: { label: 'Database does not accept writes', unit: '', threshold: false },
  node_down: { label: 'Cluster server not heard from', unit: '', threshold: false },
}

function Severity({ a }: { a: Pick<Alert, 'severity' | 'state'> }) {
  if (a.state === 'resolved') return <Badge bg="secondary-lt">resolved</Badge>
  if (a.state === 'acknowledged') return <Badge bg="azure-lt">acknowledged</Badge>
  return <Badge bg={a.severity === 'critical' ? 'danger' : 'warning'}>{a.severity}</Badge>
}

function AckForm({ alert, onDone }: { alert: Alert; onDone: () => void }) {
  const [note, setNote] = useState('')
  const ack = useMutation({ mutationFn: () => api.acknowledgeAlert(alert.id, note), onSuccess: onDone })
  return (
    <Form
      className="d-flex flex-wrap gap-2 align-items-start mt-2"
      onSubmit={(e) => {
        e.preventDefault()
        ack.mutate()
      }}
    >
      <Form.Control
        size="sm"
        style={{ maxWidth: 420 }}
        placeholder="What is being done about it?"
        aria-label="Acknowledgement note"
        value={note}
        maxLength={1000}
        onChange={(e) => setNote(e.target.value)}
        autoFocus
      />
      <Button size="sm" type="submit" disabled={!note.trim() || ack.isPending}>
        Acknowledge
      </Button>
      <Button size="sm" variant="secondary" onClick={onDone}>
        Cancel
      </Button>
      {ack.isError && <span className="small text-danger align-self-center">{errorText(ack.error)}</span>}
    </Form>
  )
}

function ActiveAlerts() {
  const client = useQueryClient()
  const list = useQuery({ queryKey: ['alerts', 'active'], queryFn: () => api.alerts('active'), refetchInterval: 10_000 })
  const [acking, setAcking] = useState<string | null>(null)
  const done = () => {
    setAcking(null)
    void client.invalidateQueries({ queryKey: ['alerts'] })
  }
  const alerts = list.data?.alerts ?? []
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconAlertTriangle size={18} className="me-1" />
          Active alerts
        </Card.Title>
      </Card.Header>
      <Card.Body>
        {list.isError && <Notice variant="danger">{errorText(list.error)}</Notice>}
        {list.data?.warnings.map((w) => (
          <Notice key={w} variant="warning">
            {w}
          </Notice>
        ))}
        {list.isSuccess && alerts.length === 0 && (
          <p className="text-secondary mb-0">
            <IconBellCheck size={18} className="me-1" />
            All clear: no rule is breached.
          </p>
        )}
        {alerts.length > 0 && (
          <Table size="sm" responsive className="mb-0">
            <thead>
              <tr>
                <th>State</th>
                <th>Alert</th>
                <th>Server</th>
                <th>Since</th>
                <th>Now</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {alerts.map((a) => (
                <tr key={a.id}>
                  <td>
                    <Severity a={a} />
                  </td>
                  <td>
                    <div className="fw-semibold">{a.rule_name}</div>
                    <div className="small text-secondary">{a.message}</div>
                    {a.state === 'acknowledged' && (
                      <div className="small">
                        {a.acknowledged_by} at {when(a.acknowledged_at)}: {a.ack_note}
                      </div>
                    )}
                    {acking === a.id && <AckForm alert={a} onDone={done} />}
                  </td>
                  <td>{a.node === 'local' ? 'this server' : a.node}</td>
                  <td className="text-nowrap">{when(a.started)}</td>
                  <td className="text-nowrap">
                    {READINGS[a.reading].threshold ? `${Math.round(a.last_value)} ${READINGS[a.reading].unit}` : ''}
                  </td>
                  <td className="text-end">
                    {a.state === 'firing' && acking !== a.id && (
                      <Button size="sm" variant="outline-primary" onClick={() => setAcking(a.id)}>
                        Acknowledge
                      </Button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </Table>
        )}
      </Card.Body>
    </Card>
  )
}

function History() {
  const list = useQuery({ queryKey: ['alerts', 'history'], queryFn: () => api.alerts('history', 100), refetchInterval: 60_000 })
  const alerts = list.data?.alerts ?? []
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconHistory size={18} className="me-1" />
          History
        </Card.Title>
        <span className="ms-auto small text-secondary">Last 100 resolved alerts; kept 90 days</span>
      </Card.Header>
      <Card.Body>
        {list.isError && <Notice variant="danger">{errorText(list.error)}</Notice>}
        {list.isSuccess && alerts.length === 0 && <p className="text-secondary mb-0">No resolved alerts yet.</p>}
        {alerts.length > 0 && (
          <Table size="sm" responsive className="mb-0">
            <thead>
              <tr>
                <th>Alert</th>
                <th>Server</th>
                <th>Fired</th>
                <th>Resolved</th>
                <th>Acknowledged</th>
              </tr>
            </thead>
            <tbody>
              {alerts.map((a) => (
                <tr key={a.id}>
                  <td>
                    <span className="me-2">
                      <Badge bg={a.severity === 'critical' ? 'danger-lt' : 'warning-lt'}>{a.severity}</Badge>
                    </span>
                    {a.rule_name}
                    <div className="small text-secondary">{a.message}</div>
                  </td>
                  <td>{a.node === 'local' ? 'this server' : a.node}</td>
                  <td className="text-nowrap">{when(a.started)}</td>
                  <td className="text-nowrap">{when(a.resolved)}</td>
                  <td className="small">
                    {a.acknowledged_by ? `${a.acknowledged_by}: ${a.ack_note ?? ''}` : <span className="text-secondary">no</span>}
                  </td>
                </tr>
              ))}
            </tbody>
          </Table>
        )}
      </Card.Body>
    </Card>
  )
}

function Rules() {
  const auth = useAuth()
  const client = useQueryClient()
  const rules = useQuery({ queryKey: ['alert-rules'], queryFn: api.alertRules })
  const [draft, setDraft] = useState<AlertRule[] | null>(null)
  // Unsaved edits, else the rules as saved.
  const current = draft ?? rules.data?.rules ?? null
  const saved = (r: { rules: AlertRule[] }) => {
    client.setQueryData(['alert-rules'], r)
    setDraft(r.rules)
  }
  const save = useMutation({ mutationFn: () => api.putAlertRules(current ?? []), onSuccess: saved })
  const reset = useMutation({ mutationFn: api.resetAlertRules, onSuccess: saved })
  const edit = (i: number, patch: Partial<AlertRule>) =>
    setDraft(current ? current.map((r, j) => (j === i ? { ...r, ...patch } : r)) : null)
  const changed = draft !== null && JSON.stringify(draft) !== JSON.stringify(rules.data?.rules)
  const ro = !auth.isAdmin

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconAdjustments size={18} className="me-1" />
          Alert rules
        </Card.Title>
        <span className="ms-auto small text-secondary">
          {rules.data?.builtin ? 'Built-in rules' : 'Changed by an administrator'} · checked every 10 seconds
        </span>
      </Card.Header>
      <Card.Body>
        <p className="small text-secondary">
          An alert fires when a reading stays above its limit for the time given, and resolves by itself when it drops
          back. In a cluster one server checks every server, so each alert appears once. Alerts are shown here only (no
          email).
        </p>
        {rules.isError && <Notice variant="danger">{errorText(rules.error)}</Notice>}
        {(save.isError || reset.isError) && <Notice variant="danger">{errorText(save.error ?? reset.error)}</Notice>}
        {current && (
          <Table size="sm" responsive className="mb-2">
            <thead>
              <tr>
                <th>On</th>
                <th>Name</th>
                <th>Reading</th>
                <th>Above</th>
                <th>For (seconds)</th>
                <th>Severity</th>
              </tr>
            </thead>
            <tbody>
              {current.map((r, i) => {
                const info = READINGS[r.reading]
                return (
                  <tr key={r.id}>
                    <td>
                      <Form.Check
                        type="switch"
                        checked={r.enabled}
                        disabled={ro}
                        aria-label={`Rule ${r.name} on`}
                        onChange={(e) => edit(i, { enabled: e.target.checked })}
                      />
                    </td>
                    <td>
                      <Form.Control
                        size="sm"
                        value={r.name}
                        disabled={ro}
                        aria-label="Rule name"
                        onChange={(e) => edit(i, { name: e.target.value })}
                      />
                    </td>
                    <td className="small">{info.label}</td>
                    <td style={{ width: 150 }}>
                      {info.threshold ? (
                        <div className="d-flex align-items-center gap-1">
                          <Form.Control
                            size="sm"
                            type="number"
                            min={0}
                            value={r.threshold}
                            disabled={ro}
                            aria-label={`${r.name} limit`}
                            onChange={(e) => edit(i, { threshold: Number(e.target.value) })}
                          />
                          <span className="small text-secondary">{info.unit === '%' ? '%' : ''}</span>
                        </div>
                      ) : (
                        <span className="small text-secondary">yes/no</span>
                      )}
                    </td>
                    <td style={{ width: 120 }}>
                      <Form.Control
                        size="sm"
                        type="number"
                        min={0}
                        max={86400}
                        value={r.for_secs}
                        disabled={ro}
                        aria-label={`${r.name} for seconds`}
                        onChange={(e) => edit(i, { for_secs: Number(e.target.value) })}
                      />
                    </td>
                    <td style={{ width: 130 }}>
                      <Form.Select
                        size="sm"
                        value={r.severity}
                        disabled={ro}
                        aria-label={`${r.name} severity`}
                        onChange={(e) => edit(i, { severity: e.target.value as AlertRule['severity'] })}
                      >
                        <option value="warning">Warning</option>
                        <option value="critical">Critical</option>
                      </Form.Select>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </Table>
        )}
        {auth.isAdmin ? (
          <div className="d-flex gap-2">
            <Button size="sm" disabled={!changed || save.isPending} onClick={() => save.mutate()}>
              Save rules
            </Button>
            <Button size="sm" variant="secondary" disabled={!changed} onClick={() => setDraft(null)}>
              Undo changes
            </Button>
            <Button
              size="sm"
              variant="ghost-secondary"
              className="ms-auto"
              disabled={rules.data?.builtin || reset.isPending}
              onClick={() => confirm('Go back to the built-in alert rules?') && reset.mutate()}
            >
              Use built-in rules
            </Button>
          </div>
        ) : (
          <p className="small text-secondary mb-0">Only administrators can change the rules.</p>
        )}
      </Card.Body>
    </Card>
  )
}

export default function Monitor() {
  return (
    <>
      <header className="kx-header">
        <div className="d-flex flex-column gap-1">
          <div className="kx-help-label mb-0">
            <h1 className="kx-title">Monitor</h1>
            <Help topic="monitor" />
          </div>
          <span className="kx-sub">Alerts on disk, memory, CPU, stored-data backlog, the database and cluster servers</span>
        </div>
      </header>
      <div style={{ maxWidth: 1100 }}>
        <ActiveAlerts />
        <Rules />
        <History />
      </div>
    </>
  )
}
