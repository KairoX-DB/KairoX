import {
  IconDatabaseExport,
  IconDatabaseImport,
  IconDatabase,
  IconDownload,
  IconFileZip,
  IconCalendarRepeat,
  IconPlayerPlay,
  IconPlayerStop,
  IconShieldCheck,
  IconTrash,
  IconUpload,
} from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Alert, Badge, Button, Card, Col, Form, ProgressBar, Row, Table } from 'react-bootstrap'
import { api, type ImportFormat, type Job, type NewSchedule, type RestoreReport } from '../api/client.ts'
import { useNavigate } from 'react-router'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { bytes, describeJob, fileBase64, parseMetrics, parseTags, percent } from '../jobs/util.ts'
import { Select } from '../components/Select.tsx'

const STATUS_BG: Record<Job['status'], string> = {
  queued: 'secondary-lt',
  running: 'blue-lt',
  succeeded: 'green-lt',
  failed: 'red-lt',
  cancelled: 'yellow-lt',
}

const when = (ms?: number | null) => (ms ? new Date(ms).toLocaleString() : '')

function useInvalidate() {
  const client = useQueryClient()
  return () => client.invalidateQueries({ queryKey: ['jobs'] })
}

function Summary({ job }: { job: Job }) {
  const s = (job.summary ?? {}) as Record<string, unknown>
  if (job.error) return <div className="text-danger small">{job.error}</div>
  if (job.status !== 'succeeded') return null
  const errors = (s.errors as string[] | undefined) ?? []
  return (
    <div className="small text-secondary">
      {s.dry_run === true && <span>Dry run: nothing was written. </span>}
      {s.ratio !== undefined && s.row_bytes !== undefined && (
        <span>
          {Number(s.points).toLocaleString()} points in {Number(s.hours).toLocaleString()} hours:{' '}
          {bytes(Number(s.row_bytes))} as rows, {bytes(Number(s.block_bytes))} as blocks
          {s.ratio !== null && ` (${Number(s.ratio).toFixed(1)}× smaller)`}.{' '}
          {Number(s.kept_rows) > 0 && `${Number(s.kept_rows).toLocaleString()} text or boolean points stay rows. `}
          {Number(s.skipped_hours) > 0 && `${Number(s.skipped_hours)} hours changed meanwhile and wait for the next run. `}
        </span>
      )}
      {s.snapshot_created !== undefined && (
        <span>
          Snapshot of {when(Number(s.snapshot_created))}: {Number(s.rows).toLocaleString()} rows
          {s.restored !== undefined && `, ${Number(s.restored).toLocaleString()} written back`}.{' '}
          {((s.skipped_tables as string[] | undefined) ?? []).length > 0 &&
            `Tables this version does not have were skipped: ${(s.skipped_tables as string[]).join(', ')}. `}
        </span>
      )}
      {Number(s.events) > 0 && <span>{Number(s.events).toLocaleString()} events. </span>}
      {Number(s.rejected) > 0 && <span className="text-warning">{Number(s.rejected)} invalid records skipped. </span>}
      {Number(s.skipped_rows) > 0 && (
        <span className="text-warning">
          {Number(s.skipped_rows)} series rows of unsupported types skipped (
          {((s.skipped_types as string[] | undefined) ?? []).join(', ')}).{' '}
        </span>
      )}
      {((s.missing as string[] | undefined) ?? []).length > 0 && (
        <span>Not found: {(s.missing as string[]).join(', ')}. </span>
      )}
      {errors.length > 0 && (
        <details>
          <summary>First errors</summary>
          <ul className="mb-0">
            {errors.map((e) => (
              <li key={e}>{e}</li>
            ))}
          </ul>
        </details>
      )}
    </div>
  )
}

function JobList() {
  const jobs = useQuery({
    queryKey: ['jobs'],
    queryFn: api.jobs,
    refetchInterval: (q) => (q.state.data?.some((j) => !['succeeded', 'failed', 'cancelled'].includes(j.status)) ? 1500 : 10000),
  })
  const invalidate = useInvalidate()
  const cancel = useMutation({ mutationFn: api.cancelJob, onSettled: invalidate })
  const remove = useMutation({ mutationFn: api.deleteJob, onSettled: invalidate })
  const list = jobs.data ?? []

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>Jobs</Card.Title>
      </Card.Header>
      {jobs.isError && <Alert variant="danger" className="m-3">{jobs.error.message}</Alert>}
      {list.length === 0 ? (
        <Card.Body className="text-secondary">No jobs yet. Start an export, an import or a backup from the menu on the left.</Card.Body>
      ) : (
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Job</th>
              <th>Status</th>
              <th style={{ minWidth: 160 }}>Progress</th>
              <th>Files</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {list.map((j) => {
              const pct = percent(j)
              const active = j.status === 'queued' || j.status === 'running'
              return (
                <tr key={j.id}>
                  <td>
                    <div>{describeJob(j)}</div>
                    <div className="small text-secondary">
                      {j.owner} · started {when(j.started ?? j.created)}
                      {j.expires && <> · kept until {when(j.expires)}</>}
                    </div>
                    <Summary job={j} />
                  </td>
                  <td>
                    <Badge bg={STATUS_BG[j.status]}>{j.status}</Badge>
                  </td>
                  <td>
                    {active && (
                      <ProgressBar now={pct ?? 100} animated={pct === null} striped={pct === null} className="mb-1" />
                    )}
                    {(j.spec as unknown as { type: string }).type !== 'config_backup' && (
                      <div className="small text-secondary">
                        {pct !== null && active && `${pct}% · `}
                        {j.progress.points.toLocaleString()} points
                      </div>
                    )}
                  </td>
                  <td>
                    {j.files.map((f) => (
                      <div key={f.name}>
                        <a href={api.jobFileUrl(j.id, f.name)} download>
                          <IconDownload size={16} className="me-1" />
                          {f.name}
                        </a>{' '}
                        <span className="small text-secondary">{bytes(f.bytes)}</span>
                      </div>
                    ))}
                  </td>
                  <td className="text-end text-nowrap">
                    {active ? (
                      <Button size="sm" variant="outline-warning" onClick={() => cancel.mutate(j.id)}>
                        <IconPlayerStop size={16} className="me-1" />
                        Cancel
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="ghost-danger"
                        title="Delete the job and its files"
                        onClick={() => remove.mutate(j.id)}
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
      )}
    </Card>
  )
}

const DAY = 24 * 3600 * 1000
const localInput = (ms: number) => new Date(ms - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 16)

function ExportForm() {
  const invalidate = useInvalidate()
  const navigate = useNavigate()
  const [metrics, setMetrics] = useState('')
  const [events, setEvents] = useState('')
  const [tags, setTags] = useState('')
  const [start, setStart] = useState(() => localInput(Date.now() - DAY))
  const [end, setEnd] = useState('')
  const [format, setFormat] = useState<'jsonl' | 'csv' | 'parquet'>('jsonl')
  const [compression, setCompression] = useState<'zstd' | 'gzip' | 'none'>('zstd')
  const [encrypt, setEncrypt] = useState(false)
  const [pass, setPass] = useState('')
  const [pass2, setPass2] = useState('')
  const passOk = !encrypt || (pass.length >= 12 && pass === pass2)
  const start_ = useMutation({
    mutationFn: () =>
      api.startJob({
        type: 'export',
        metrics: parseMetrics(metrics),
        events: parseMetrics(events),
        tags: parseTags(tags),
        start: new Date(start).getTime(),
        end: end ? new Date(end).getTime() : undefined,
        format,
        compression: format === 'parquet' ? 'none' : compression,
        passphrase: encrypt ? pass : undefined,
      }),
    onSuccess: () => {
      invalidate()
      navigate('/jobs')
    },
  })
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconDatabaseExport size={18} className="me-1" />
          Export data
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            start_.mutate()
          }}
        >
          <Form.Group className="mb-2">
            <Form.Label>Metrics</Form.Label>
            <Form.Control
              value={metrics}
              onChange={(e) => setMetrics(e.target.value)}
              placeholder="boiler.temp, line1.*"
              required={!events.trim()}
            />
            <Form.Text>Names or patterns with *, separated by commas.</Form.Text>
          </Form.Group>
          <Form.Group className="mb-2">
            <Form.Label htmlFor="export-events">Streams of events and alarms (optional)</Form.Label>
            <Form.Control
              id="export-events"
              value={events}
              onChange={(e) => setEvents(e.target.value)}
              placeholder="boiler01, line*"
            />
            <Form.Text>They go to a file of their own, always as JSON lines.</Form.Text>
          </Form.Group>
          <Form.Group className="mb-2">
            <Form.Label>Tag filter (optional)</Form.Label>
            <Form.Control as="textarea" rows={2} value={tags} onChange={(e) => setTags(e.target.value)} placeholder="site=plant1,plant2" />
          </Form.Group>
          <Row className="g-2 mb-2">
            <Col sm={6}>
              <Form.Label>From</Form.Label>
              <Form.Control type="datetime-local" value={start} onChange={(e) => setStart(e.target.value)} required />
            </Col>
            <Col sm={6}>
              <Form.Label>To (empty: now)</Form.Label>
              <Form.Control type="datetime-local" value={end} onChange={(e) => setEnd(e.target.value)} />
            </Col>
          </Row>
          <Row className="g-2 mb-3">
            <Col sm={6}>
              <Form.Label>Format</Form.Label>
              <Select value={format} onChange={(e) => setFormat(e.target.value as typeof format)}>
                <option value="jsonl">JSON lines (KairosDB compatible)</option>
                <option value="csv">CSV</option>
                <option value="parquet">Parquet</option>
              </Select>
            </Col>
            <Col sm={6}>
              <Form.Label>Compression</Form.Label>
              <Select
                value={format === 'parquet' ? 'zstd' : compression}
                disabled={format === 'parquet'}
                onChange={(e) => setCompression(e.target.value as typeof compression)}
              >
                <option value="zstd">zstd</option>
                <option value="gzip">gzip</option>
                <option value="none">none</option>
              </Select>
            </Col>
          </Row>
          <Form.Check
            id="export-encrypt"
            className="mb-2"
            label="Encrypt the file with a passphrase"
            checked={encrypt}
            onChange={(e) => setEncrypt(e.target.checked)}
          />
          {encrypt && (
            <Row className="g-2 mb-3">
              <Col sm={6}>
                <Form.Control
                  type="password"
                  placeholder="Passphrase (12+ characters)"
                  value={pass}
                  minLength={12}
                  onChange={(e) => setPass(e.target.value)}
                  autoComplete="new-password"
                  required
                />
              </Col>
              <Col sm={6}>
                <Form.Control
                  type="password"
                  placeholder="Repeat the passphrase"
                  value={pass2}
                  onChange={(e) => setPass2(e.target.value)}
                  isInvalid={pass2.length > 0 && pass2 !== pass}
                  autoComplete="new-password"
                  required
                />
              </Col>
              <Form.Text>KairoX does not keep the passphrase. Without it the file cannot be read.</Form.Text>
            </Row>
          )}
          {start_.isError && <Alert variant="danger">{start_.error.message}</Alert>}
          <Button type="submit" disabled={start_.isPending || !passOk}>
            Start export
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

function ImportForm() {
  const invalidate = useInvalidate()
  const [file, setFile] = useState<File | null>(null)
  const [format, setFormat] = useState<ImportFormat>('auto')
  const [dryRun, setDryRun] = useState(true)
  const [pass, setPass] = useState('')
  const encrypted = file?.name.endsWith('.kxenc') ?? false
  const navigate = useNavigate()
  const upload = useMutation({
    mutationFn: () => api.importFile(file!, format, dryRun, encrypted ? pass : undefined),
    onSuccess: () => {
      invalidate()
      navigate('/jobs')
    },
  })
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconDatabaseImport size={18} className="me-1" />
          Import data
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          KairoX exports (also encrypted ones), KairosDB export files and write bodies, CSV and Parquet, plain or compressed. A point with the
          same series and timestamp replaces the stored one.
        </p>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            upload.mutate()
          }}
        >
          <Form.Group className="mb-2">
            <Form.Control type="file" onChange={(e) => setFile((e.target as HTMLInputElement).files?.[0] ?? null)} required />
          </Form.Group>
          <Row className="g-2 mb-2 align-items-center">
            <Col sm={6}>
              <Select value={format} onChange={(e) => setFormat(e.target.value as ImportFormat)}>
                <option value="auto">Detect the format</option>
                <option value="jsonl">JSON lines</option>
                <option value="json">KairosDB write body (JSON)</option>
                <option value="csv">CSV</option>
                <option value="parquet">Parquet</option>
              </Select>
            </Col>
            <Col sm={6}>
              <Form.Check
                id="import-dry-run"
                label="Dry run: check only, write nothing"
                checked={dryRun}
                onChange={(e) => setDryRun(e.target.checked)}
              />
            </Col>
          </Row>
          {encrypted && (
            <Form.Group className="mb-2">
              <Form.Label>Passphrase</Form.Label>
              <Form.Control
                type="password"
                value={pass}
                onChange={(e) => setPass(e.target.value)}
                placeholder="The passphrase used for the export"
                autoComplete="off"
                required
              />
              <Form.Text>This file is encrypted.</Form.Text>
            </Form.Group>
          )}
          {upload.isError && <Alert variant="danger">{upload.error.message}</Alert>}
          <Button type="submit" disabled={!file || (encrypted && !pass) || upload.isPending}>
            {upload.isPending ? 'Uploading…' : dryRun ? 'Upload and check' : 'Upload and import'}
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

function KairosDbImport() {
  const invalidate = useInvalidate()
  const navigate = useNavigate()
  const [keyspace, setKeyspace] = useState('kairosdb')
  const [hosts, setHosts] = useState('')
  const [prefix, setPrefix] = useState('')
  const [rename, setRename] = useState('')
  const [dryRun, setDryRun] = useState(true)
  const start_ = useMutation({
    mutationFn: () =>
      api.startJob({
        type: 'import_kairosdb',
        keyspace,
        contact_points: hosts.split(/[\s,]+/).filter(Boolean),
        metric_prefix: prefix || null,
        rename_prefix: rename || null,
        dry_run: dryRun,
      }),
    onSuccess: () => {
      invalidate()
      navigate('/jobs')
    },
  })
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconDatabaseImport size={18} className="me-1" />
          Import from KairosDB
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          Copies a KairosDB 1.x keyspace from Cassandra. Long and double values are copied; importing again overwrites,
          never duplicates.
        </p>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            start_.mutate()
          }}
        >
          <Row className="g-2 mb-2">
            <Col sm={6}>
              <Form.Label className="small">Keyspace</Form.Label>
              <Form.Control value={keyspace} onChange={(e) => setKeyspace(e.target.value)} required />
            </Col>
            <Col sm={6}>
              <Form.Label className="small">Cassandra nodes (blank: KairoX's own)</Form.Label>
              <Form.Control placeholder="10.0.0.5:9042" value={hosts} onChange={(e) => setHosts(e.target.value)} />
            </Col>
            <Col sm={6}>
              <Form.Label className="small">Only metrics starting with</Form.Label>
              <Form.Control placeholder="all metrics" value={prefix} onChange={(e) => setPrefix(e.target.value)} />
            </Col>
            <Col sm={6}>
              <Form.Label className="small">Rename: add in front</Form.Label>
              <Form.Control placeholder="keep names" value={rename} onChange={(e) => setRename(e.target.value)} />
            </Col>
          </Row>
          <Form.Check
            className="mb-2"
            id="kdb-dry-run"
            label="Dry run: read and count, write nothing"
            checked={dryRun}
            onChange={(e) => setDryRun(e.target.checked)}
          />
          {start_.isError && <Alert variant="danger">{start_.error.message}</Alert>}
          <Button type="submit" disabled={start_.isPending}>
            {dryRun ? 'Check keyspace' : 'Start import'}
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

function Backup() {
  const invalidate = useInvalidate()
  const [pass, setPass] = useState('')
  const [pass2, setPass2] = useState('')
  const [includeConfig, setIncludeConfig] = useState(true)
  const navigate = useNavigate()
  const backup = useMutation({
    mutationFn: () => api.startJob({ type: 'config_backup', passphrase: pass, include_config: includeConfig }),
    onSuccess: () => {
      setPass('')
      setPass2('')
      navigate('/jobs')
      return invalidate()
    },
  })

  const [file, setFile] = useState<File | null>(null)
  const [rpass, setRpass] = useState('')
  const [confirm, setConfirm] = useState('')
  const [report, setReport] = useState<RestoreReport | null>(null)
  const restore = useMutation({
    mutationFn: async (apply: boolean) =>
      api.restoreConfig(await fileBase64(file!), rpass, apply ? confirm : undefined),
    onSuccess: (r) => {
      setReport(r)
      if (r.applied) setConfirm('')
    },
  })

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconShieldCheck size={18} className="me-1" />
          Configuration and security backup
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          One encrypted file with the admin password hash, API key hashes and the config file. Keep the passphrase
          safe: without it the file cannot be restored.
        </p>
        <Form
          className="mb-4"
          onSubmit={(e) => {
            e.preventDefault()
            backup.mutate()
          }}
        >
          <Row className="g-2 mb-2">
            <Col sm={6}>
              <Form.Control
                type="password"
                placeholder="Passphrase (12+ characters)"
                value={pass}
                minLength={12}
                onChange={(e) => setPass(e.target.value)}
                autoComplete="new-password"
                required
              />
            </Col>
            <Col sm={6}>
              <Form.Control
                type="password"
                placeholder="Repeat the passphrase"
                value={pass2}
                onChange={(e) => setPass2(e.target.value)}
                isInvalid={pass2.length > 0 && pass2 !== pass}
                autoComplete="new-password"
                required
              />
            </Col>
          </Row>
          <Form.Check
            id="backup-config"
            className="mb-2"
            label="Include the config file (it may contain the Cassandra password)"
            checked={includeConfig}
            onChange={(e) => setIncludeConfig(e.target.checked)}
          />
          {backup.isError && <Alert variant="danger">{backup.error.message}</Alert>}
          <Button type="submit" disabled={pass.length < 12 || pass !== pass2 || backup.isPending}>
            Start backup
          </Button>
        </Form>

        <h4>Restore</h4>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            restore.mutate(false)
          }}
        >
          <Row className="g-2 mb-2">
            <Col sm={6}>
              <Form.Control
                type="file"
                accept=".kxbackup"
                onChange={(e) => {
                  setFile((e.target as HTMLInputElement).files?.[0] ?? null)
                  setReport(null)
                }}
                required
              />
            </Col>
            <Col sm={6}>
              <Form.Control
                type="password"
                placeholder="Passphrase"
                value={rpass}
                onChange={(e) => setRpass(e.target.value)}
                autoComplete="off"
                required
              />
            </Col>
          </Row>
          {restore.isError && <Alert variant="danger">{restore.error.message}</Alert>}
          <Button type="submit" variant="outline-primary" disabled={!file || !rpass || restore.isPending}>
            Preview
          </Button>
        </Form>
        {report && (
          <div className="mt-3">
            <p className="mb-1">
              Backup from {when(report.created)} (KairoX {report.kairox}): {report.added.length} records added,{' '}
              {report.changed.length} changed, {report.removed.length} removed, {report.unchanged} unchanged.
            </p>
            {[...report.added.map((k) => `+ ${k}`), ...report.changed.map((k) => `~ ${k}`), ...report.removed.map((k) => `- ${k}`)]
              .length > 0 && (
              <pre className="small">
                {[...report.added.map((k) => `+ ${k}`), ...report.changed.map((k) => `~ ${k}`), ...report.removed.map((k) => `- ${k}`)].join('\n')}
              </pre>
            )}
            {report.config && (
              <details className="mb-2">
                <summary>Config file in the backup (copy it into place by hand)</summary>
                <pre className="small">{report.config}</pre>
              </details>
            )}
            {report.applied ? (
              <Alert variant="success">Restored. API keys and the admin password now match the backup.</Alert>
            ) : (
              <Row className="g-2 align-items-center">
                <Col sm={6}>
                  <Form.Control
                    placeholder="Type RESTORE to apply"
                    value={confirm}
                    onChange={(e) => setConfirm(e.target.value)}
                  />
                </Col>
                <Col sm={6}>
                  <Button variant="danger" disabled={confirm !== 'RESTORE' || restore.isPending} onClick={() => restore.mutate(true)}>
                    Restore now
                  </Button>
                </Col>
              </Row>
            )}
          </div>
        )}
      </Card.Body>
    </Card>
  )
}

const DAILY_COMPRESSION: NewSchedule = {
  name: 'Daily history compression',
  every_hours: 24,
  job: { type: 'pack_blocks', min_age_hours: 24 },
}

/** The switch for compressing new history every day: pauses, resumes or makes the schedule. */
function DailyCompression() {
  const client = useQueryClient()
  const list = useQuery({ queryKey: ['schedules'], queryFn: api.schedules, refetchInterval: 30_000 })
  const daily = (list.data ?? []).filter((s) => s.job.type === 'pack_blocks' && s.every_hours <= 24)
  const active = daily.find((s) => s.enabled)
  const flip = useMutation({
    mutationFn: async (on: boolean) => {
      if (!on) await Promise.all(daily.filter((s) => s.enabled).map((s) => api.setScheduleEnabled(s.id, false)))
      else if (daily[0]) await api.setScheduleEnabled(daily[0].id, true)
      else await api.createSchedule(DAILY_COMPRESSION)
    },
    onSettled: () =>
      Promise.all([
        client.invalidateQueries({ queryKey: ['schedules'] }),
        // The Overview shows whether it is on.
        client.invalidateQueries({ queryKey: ['server-metrics'] }),
      ]),
  })
  const error = flip.error ?? list.error
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconCalendarRepeat size={18} className="me-1" />
          Compress new history every day
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          Once a day, hours that ended more than a day ago are packed for every metric. The disk use drops and charts
          over months or years load much faster. In a cluster it runs on one server, for all of them.
        </p>
        <Form.Check
          type="switch"
          id="pack-daily"
          label={active ? 'On' : 'Off'}
          aria-label="Compress new history every day"
          checked={!!active}
          disabled={!list.data || flip.isPending}
          onChange={(e) => flip.mutate(e.target.checked)}
        />
        {active && (
          <div className="small text-secondary mt-1">
            Next run {when(active.next_run)}. Last run: {when(active.last_run) || 'none yet'}.
          </div>
        )}
        {active?.last_error && <div className="small text-danger mt-1">{active.last_error}</div>}
        {error && (
          <Alert variant="danger" className="mt-2 mb-0">
            {error.message}
          </Alert>
        )}
      </Card.Body>
    </Card>
  )
}

function PackBlocks() {
  const invalidate = useInvalidate()
  const navigate = useNavigate()
  const [metrics, setMetrics] = useState('')
  const [age, setAge] = useState(24)
  const [dryRun, setDryRun] = useState(true)
  const start_ = useMutation({
    mutationFn: () =>
      api.startJob({ type: 'pack_blocks', metrics: parseMetrics(metrics), min_age_hours: age, dry_run: dryRun }),
    onSuccess: () => {
      invalidate()
      navigate('/jobs')
    },
  })
  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconFileZip size={18} className="me-1" />
          Compress now
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          Packs each finished hour of a series into one compressed block (Gorilla encoding), usually 5 to 15 times
          smaller on disk. Nothing is lost: queries return exactly the same values, quality codes included. New data
          keeps arriving as before and is packed by the next run. Text and on/off
          values stay as they are. Run a dry run first to see the saving. Needs the Cassandra backend.
        </p>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            start_.mutate()
          }}
        >
          <Row className="g-2 mb-2">
            <Col sm={8}>
              <Form.Label className="small">Metrics (blank: all)</Form.Label>
              <Form.Control placeholder="boiler.*, line1.speed" value={metrics} onChange={(e) => setMetrics(e.target.value)} />
            </Col>
            <Col sm={4}>
              <Form.Label className="small">Only hours older than</Form.Label>
              <Select value={age} onChange={(e) => setAge(Number(e.target.value))}>
                <option value={1}>1 hour</option>
                <option value={24}>1 day</option>
                <option value={168}>1 week</option>
                <option value={720}>30 days</option>
              </Select>
            </Col>
          </Row>
          <Form.Check
            className="mb-2"
            id="pack-dry-run"
            label="Dry run: measure the saving, change nothing"
            checked={dryRun}
            onChange={(e) => setDryRun(e.target.checked)}
          />
          {start_.isError && <Alert variant="danger">{start_.error.message}</Alert>}
          <Button type="submit" disabled={start_.isPending}>
            {dryRun ? 'Measure' : 'Start compressing'}
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

const KEEP: [number, string][] = [
  [7, '7 days'],
  [30, '30 days'],
  [90, '90 days'],
  [365, '1 year'],
  [0, 'until deleted'],
]

function Snapshots() {
  const invalidate = useInvalidate()
  const navigate = useNavigate()
  const jobs = useQuery({ queryKey: ['jobs'], queryFn: api.jobs, refetchInterval: 5000 })
  const snaps = (jobs.data ?? []).filter((j) => (j.spec as unknown as { type: string }).type === 'db_snapshot')
  const [keep, setKeep] = useState(30)
  const [chosen, setChosen] = useState<string | null>(null)
  const [mode, setMode] = useState<'merge' | 'replace'>('merge')
  const [confirmText, setConfirmText] = useState('')
  const take = useMutation({
    mutationFn: () => api.startJob({ type: 'db_snapshot', keep_days: keep }),
    onSuccess: () => invalidate(),
  })
  const restore = useMutation({
    mutationFn: (dryRun: boolean) =>
      api.startJob({
        type: 'db_restore',
        snapshot: chosen!,
        mode,
        dry_run: dryRun,
        confirm: dryRun ? undefined : confirmText,
      }),
    onSuccess: () => {
      setConfirmText('')
      invalidate()
      navigate('/jobs')
    },
  })
  const remove = useMutation({ mutationFn: api.deleteJob, onSettled: invalidate })
  // A file on a server's own disk downloads and restores from any server
  // (fetched from the one holding it); show where it lives in a cluster.
  const cluster = useQuery({ queryKey: ['cluster'], queryFn: api.cluster })
  const servers = cluster.data?.enabled ? cluster.data.members.length : 1
  const here = cluster.data?.node_id
  const holder = (j: Job) => {
    const m = cluster.data?.members.find((x) => x.id === j.node)
    return m ? `${m.id} (${m.http})` : (j.node ?? '')
  }
  const [file, setFile] = useState<File | null>(null)
  const upload = useMutation({
    mutationFn: () => api.uploadSnapshot(file!, keep),
    onSuccess: () => {
      setFile(null)
      invalidate()
    },
  })
  const chosenJob = snaps.find((j) => j.id === chosen)

  return (
    <>
      <Card className="mb-3">
        <Card.Header>
          <Card.Title>
            <IconDatabase size={18} className="me-1" />
            Database snapshots
          </Card.Title>
        </Card.Header>
        <Card.Body>
          <p className="text-secondary small">
            A snapshot copies every stored point, series, roll-up and asset definition into one compressed file,
            kept with the other job files (this server's disk, or the job storage set under Settings). KairoX keeps
            running and accepting data meanwhile; everything stored before the snapshot started is in it. Users,
            passwords and API keys are not: save them with the encrypted configuration backup.
          </p>
          <Row className="g-2 align-items-end">
            <Col sm={4}>
              <Form.Label className="small">Keep the snapshot</Form.Label>
              <Select value={keep} onChange={(e) => setKeep(Number(e.target.value))}>
                {KEEP.map(([v, l]) => (
                  <option key={v} value={v}>
                    {l}
                  </option>
                ))}
              </Select>
            </Col>
            <Col sm={8}>
              <Button onClick={() => take.mutate()} disabled={take.isPending}>
                Take a snapshot now
              </Button>
            </Col>
          </Row>
          {take.isError && (
            <Alert variant="danger" className="mt-2">
              {take.error.message}
            </Alert>
          )}
          <Row className="g-2 align-items-end mt-2">
            <Col sm={8}>
              <Form.Label className="small" htmlFor="snapshot-file">
                Or upload a snapshot file (<code>.kxsnap</code>), for example from another installation
              </Form.Label>
              <Form.Control
                id="snapshot-file"
                type="file"
                accept=".kxsnap"
                onChange={(e) => setFile((e.target as HTMLInputElement).files?.[0] ?? null)}
              />
            </Col>
            <Col sm={4}>
              <Button variant="outline-primary" onClick={() => upload.mutate()} disabled={!file || upload.isPending}>
                <IconUpload size={16} className="me-1" />
                {upload.isPending ? 'Uploading…' : 'Upload'}
              </Button>
            </Col>
          </Row>
          <div className="small text-secondary mt-1">
            The file is read completely and checked before it is listed; then restore it as below.
          </div>
          {upload.isError && (
            <Alert variant="danger" className="mt-2">
              {upload.error.message}
            </Alert>
          )}
        </Card.Body>
        {snaps.length > 0 && (
          <Table responsive className="card-table table-vcenter mb-0">
            <thead>
              <tr>
                <th>Taken</th>
                <th>Status</th>
                <th>Rows</th>
                <th>File</th>
                <th>Kept until</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {snaps.map((j) => {
                const f = j.files[0]
                const sum = j.summary as { rows?: number; snapshot_created?: number } | null
                const rows = sum?.rows
                const uploaded = (j.spec as unknown as { uploaded?: string }).uploaded
                return (
                  <tr key={j.id} className={j.id === chosen ? 'table-active' : undefined}>
                    <td>
                      {when(sum?.snapshot_created ?? j.started ?? j.created)}
                      {uploaded && <div className="small text-secondary">uploaded: {uploaded}</div>}
                    </td>
                    <td>
                      <Badge bg={STATUS_BG[j.status]}>{j.status}</Badge>
                      {j.error && <div className="small text-danger">{j.error}</div>}
                    </td>
                    <td>{rows !== undefined ? rows.toLocaleString() : j.progress.points.toLocaleString()}</td>
                    <td>
                      {f && (
                        <a href={api.jobFileUrl(j.id, f.name)} download>
                          <IconDownload size={16} className="me-1" />
                          {bytes(f.bytes)}
                        </a>
                      )}
                      {f && servers > 1 && !j.location && j.node && (
                        <div className="small text-secondary">
                          on {j.node === here ? 'this server' : `server ${holder(j)}`}
                        </div>
                      )}
                    </td>
                    <td>{j.status === 'succeeded' ? when(j.expires) || 'until deleted' : ''}</td>
                    <td className="text-end text-nowrap">
                      {j.status === 'succeeded' && (
                        <Button size="sm" variant="outline-danger" className="me-1" onClick={() => setChosen(j.id)}>
                          Restore…
                        </Button>
                      )}
                      <Button
                        size="sm"
                        variant="ghost-danger"
                        title="Delete the snapshot"
                        onClick={() => confirm('Delete this snapshot and its file?') && remove.mutate(j.id)}
                      >
                        <IconTrash size={16} />
                      </Button>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </Table>
        )}
      </Card>
      {chosenJob && (
        <Card className="mb-3 border-danger">
          <Card.Header>
            <Card.Title>Restore the snapshot of {when(chosenJob.started ?? chosenJob.created)}</Card.Title>
          </Card.Header>
          <Card.Body>
            <Form.Check
              type="radio"
              id="restore-merge"
              name="restore-mode"
              checked={mode === 'merge'}
              onChange={() => setMode('merge')}
              label="Merge: put back every value in the snapshot; data written since stays (recommended)"
            />
            <Form.Check
              type="radio"
              id="restore-replace"
              name="restore-mode"
              className="mb-3"
              checked={mode === 'replace'}
              onChange={() => setMode('replace')}
              label="Replace: delete all stored data first, so it is exactly the snapshot (data written since is lost)"
            />
            <p className="small text-secondary">
              Check the file first: it is read completely and nothing is written. A restore checks it again before
              writing anything.
            </p>
            <Row className="g-2 align-items-center">
              <Col sm="auto">
                <Button variant="outline-primary" disabled={restore.isPending} onClick={() => restore.mutate(true)}>
                  Check file
                </Button>
              </Col>
              <Col sm={4}>
                <Form.Control
                  placeholder="Type RESTORE to confirm"
                  value={confirmText}
                  onChange={(e) => setConfirmText(e.target.value)}
                />
              </Col>
              <Col sm="auto">
                <Button
                  variant="danger"
                  disabled={confirmText !== 'RESTORE' || restore.isPending}
                  onClick={() => restore.mutate(false)}
                >
                  Restore now
                </Button>
              </Col>
              <Col sm="auto">
                <Button variant="link" onClick={() => setChosen(null)}>
                  Cancel
                </Button>
              </Col>
            </Row>
            {restore.isError && (
              <Alert variant="danger" className="mt-2">
                {restore.error.message}
              </Alert>
            )}
          </Card.Body>
        </Card>
      )}
    </>
  )
}

const EVERY: [number, string][] = [
  [1, 'every hour'],
  [6, 'every 6 hours'],
  [24, 'every day'],
  [168, 'every week'],
]

function Schedules() {
  const client = useQueryClient()
  const invalidate = useInvalidate()
  const list = useQuery({ queryKey: ['schedules'], queryFn: api.schedules, refetchInterval: 30_000 })
  const refresh = () => client.invalidateQueries({ queryKey: ['schedules'] })
  const [name, setName] = useState('')
  const [kind, setKind] = useState<'export' | 'config_backup' | 'pack_blocks' | 'db_snapshot'>('config_backup')
  const [every, setEvery] = useState(24)
  const [metrics, setMetrics] = useState('')
  const [events, setEvents] = useState('')
  const [format, setFormat] = useState<'jsonl' | 'csv' | 'parquet'>('jsonl')
  const [pass, setPass] = useState('')
  const create = useMutation({
    mutationFn: () => {
      const job: NewSchedule['job'] =
        kind === 'export'
          ? { type: 'export', metrics: parseMetrics(metrics), events: parseMetrics(events), lookback_hours: every, format }
          : kind === 'pack_blocks'
            ? { type: 'pack_blocks', min_age_hours: 24 }
            : kind === 'db_snapshot'
              ? { type: 'db_snapshot', keep_days: 30 }
              : { type: 'config_backup', passphrase: pass, include_config: true }
      return api.createSchedule({ name, every_hours: every, job })
    },
    onSuccess: () => {
      setName('')
      setPass('')
      return refresh()
    },
  })
  const remove = useMutation({ mutationFn: api.deleteSchedule, onSuccess: refresh })
  const pause = useMutation({
    mutationFn: (s: { id: string; enabled: boolean }) => api.setScheduleEnabled(s.id, s.enabled),
    onSuccess: () => Promise.all([refresh(), client.invalidateQueries({ queryKey: ['server-metrics'] })]),
  })
  const run = useMutation({
    mutationFn: api.runSchedule,
    onSuccess: () => Promise.all([refresh(), invalidate()]),
  })
  const label = (h: number) => EVERY.find(([v]) => v === h)?.[1] ?? `every ${h} hours`

  return (
    <Card className="mb-3">
      <Card.Header>
        <Card.Title>
          <IconCalendarRepeat size={18} className="me-1" />
          Schedules
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <p className="text-secondary small">
          Repeat a backup, or an export of the data since the last run. Runs missed while KairoX was stopped are
          skipped. A backup schedule keeps its passphrase with the security records so it can run unattended.
        </p>
        {(list.data?.length ?? 0) > 0 && (
          <Table size="sm" responsive className="mb-3">
            <thead>
              <tr>
                <th>On</th>
                <th>Name</th>
                <th>Runs</th>
                <th>Next run</th>
                <th>Last run</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {list.data!.map((s) => (
                <tr key={s.id}>
                  <td>
                    <Form.Check
                      type="switch"
                      aria-label={`Run "${s.name}"`}
                      checked={s.enabled}
                      disabled={pause.isPending}
                      onChange={(e) => pause.mutate({ id: s.id, enabled: e.target.checked })}
                    />
                  </td>
                  <td>
                    {s.name}
                    <div className="small text-secondary">
                      {s.job.type === 'export'
                        ? `Export ${[...s.job.metrics, ...(s.job.events ?? []).map((e) => `events of ${e}`)].join(', ')}`
                        : s.job.type === 'pack_blocks'
                          ? 'Compress stored history'
                          : s.job.type === 'db_snapshot'
                            ? 'Database snapshot'
                            : 'Configuration backup'}
                    </div>
                  </td>
                  <td>{label(s.every_hours)}</td>
                  <td>{s.enabled ? when(s.next_run) : 'paused'}</td>
                  <td>
                    {when(s.last_run) || 'never'}
                    {s.last_error && <div className="small text-danger">{s.last_error}</div>}
                  </td>
                  <td className="text-end text-nowrap">
                    <Button size="sm" variant="ghost-primary" title="Run now" onClick={() => run.mutate(s.id)}>
                      <IconPlayerPlay size={16} />
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost-danger"
                      title="Delete schedule"
                      onClick={() => confirm(`Delete the schedule "${s.name}"?`) && remove.mutate(s.id)}
                    >
                      <IconTrash size={16} />
                    </Button>
                  </td>
                </tr>
              ))}
            </tbody>
          </Table>
        )}
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Row className="g-2 mb-2">
            <Col md={4}>
              <Form.Control value={name} onChange={(e) => setName(e.target.value)} placeholder="Name, e.g. nightly backup" required />
            </Col>
            <Col md={4}>
              <Select value={kind} onChange={(e) => setKind(e.target.value as typeof kind)}>
                <option value="config_backup">Configuration backup</option>
                <option value="export">Export</option>
                <option value="pack_blocks">Compress stored history</option>
                <option value="db_snapshot">Database snapshot</option>
              </Select>
            </Col>
            <Col md={4}>
              <Select value={every} onChange={(e) => setEvery(Number(e.target.value))}>
                {EVERY.map(([v, l]) => (
                  <option key={v} value={v}>
                    {l}
                  </option>
                ))}
              </Select>
            </Col>
          </Row>
          {kind === 'export' ? (
            <Row className="g-2 mb-2">
              <Col md={4}>
                <Form.Control
                  value={metrics}
                  onChange={(e) => setMetrics(e.target.value)}
                  placeholder="Metrics: boiler.temp, line1.*"
                  required={!events.trim()}
                />
              </Col>
              <Col md={4}>
                <Form.Control
                  value={events}
                  onChange={(e) => setEvents(e.target.value)}
                  placeholder="Event streams: boiler01, line*"
                />
              </Col>
              <Col md={4}>
                <Select value={format} onChange={(e) => setFormat(e.target.value as typeof format)}>
                  <option value="jsonl">JSON lines</option>
                  <option value="csv">CSV</option>
                  <option value="parquet">Parquet</option>
                </Select>
              </Col>
            </Row>
          ) : kind === 'pack_blocks' ? (
            <p className="small text-secondary">Each run packs the hours that ended more than a day before it.</p>
          ) : kind === 'db_snapshot' ? (
            <p className="small text-secondary">Each snapshot is kept for 30 days.</p>
          ) : (
            <Form.Control
              className="mb-2"
              type="password"
              value={pass}
              onChange={(e) => setPass(e.target.value)}
              placeholder="Backup passphrase (12+ characters)"
              minLength={12}
              required
              autoComplete="new-password"
            />
          )}
          {(create.isError || run.isError || remove.isError || pause.isError) && (
            <Alert variant="danger">{(create.error ?? run.error ?? remove.error ?? pause.error)!.message}</Alert>
          )}
          <Button type="submit" disabled={create.isPending}>
            Add schedule
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}

/** Sub-pages of the Jobs section; App.tsx mounts them under SectionLayout. */
export function JobsPage() {
  return (
    <>
      <SubPageHeader title="Jobs" help="jobs">
        Exports, imports and backups run in the background at low priority. Leave this page and come back later;
        finished files can be downloaded for 7 days.
      </SubPageHeader>
      <JobList />
    </>
  )
}

export function ExportPage() {
  return (
    <>
      <SubPageHeader title="Export data" help="jobExport">Write metrics and events to a file you can download or import elsewhere.</SubPageHeader>
      <ExportForm />
    </>
  )
}

export function ImportPage() {
  return (
    <>
      <SubPageHeader title="Import data" help="jobImport">Load points from a file. Try a dry run first.</SubPageHeader>
      <ImportForm />
    </>
  )
}

export function KairosDbPage() {
  return (
    <>
      <SubPageHeader title="Import from KairosDB" help="jobKairosDb">Copy data straight from an existing KairosDB keyspace.</SubPageHeader>
      <KairosDbImport />
    </>
  )
}

export function SchedulesPage() {
  return (
    <>
      <SubPageHeader title="Schedules" help="jobSchedules">Run backups and exports on a timer.</SubPageHeader>
      <Schedules />
    </>
  )
}

export function BackupPage() {
  return (
    <>
      <SubPageHeader title="Backup and restore" help="jobBackup">Save or restore the configuration and security records.</SubPageHeader>
      <Backup />
    </>
  )
}

export function PackPage() {
  return (
    <>
      <SubPageHeader title="Compress stored history" help="jobPack">Store finished hours in compressed blocks to save disk.</SubPageHeader>
      <DailyCompression />
      <PackBlocks />
    </>
  )
}

export function SnapshotsPage() {
  return (
    <>
      <SubPageHeader title="Database snapshots" help="jobSnapshots">Save all stored data to a file, and put it back.</SubPageHeader>
      <Snapshots />
    </>
  )
}
