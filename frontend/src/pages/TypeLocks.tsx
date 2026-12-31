// Type locks: metrics that accept values of one data type only. Off for every metric until an administrator adds one.

import { IconTrash } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Alert, Button, Card, Form, Table } from 'react-bootstrap'
import { api, ApiError, type DataType } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { HelpLabel } from '../components/Help.tsx'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { Select } from '../components/Select.tsx'

const TYPES: Record<DataType, { label: string; example: string }> = {
  number: { label: 'Number', example: 'Whole and decimal numbers: 10, 10.5' },
  string: { label: 'String', example: 'Text: "RUNNING", "0042"' },
  bool: { label: 'Bool', example: 'true or false' },
  array: { label: 'Array', example: 'A list of numbers: [1, 2.5, 3]' },
}

const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))

export default function TypeLocksPage() {
  const auth = useAuth()
  const client = useQueryClient()
  const locks = useQuery({ queryKey: ['type-locks'], queryFn: api.typeLocks })
  const refresh = () => client.invalidateQueries({ queryKey: ['type-locks'] })
  const remove = useMutation({ mutationFn: api.unlockType, onSuccess: refresh })
  return (
    <>
      <SubPageHeader title="Type locks" help="typeLock">
        A locked metric accepts one type of value and refuses the others with an error. Metrics not listed here accept
        every type.
      </SubPageHeader>
      <div className="kx-split">
        <Card className="kx-split-main">
          <Table responsive hover className="card-table table-vcenter mb-0">
            <thead>
              <tr>
                <th>Metric</th>
                <th>Accepts</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {locks.isError && (
                <tr>
                  <td colSpan={3} className="text-danger">
                    {errorText(locks.error)}
                  </td>
                </tr>
              )}
              {locks.data?.length === 0 && (
                <tr>
                  <td colSpan={3} className="text-secondary">
                    No metric is locked.
                  </td>
                </tr>
              )}
              {locks.data?.map((l) => (
                <tr key={l.metric}>
                  <td className="font-monospace">{l.metric}</td>
                  <td>{TYPES[l.type].label}</td>
                  <td className="text-end">
                    {auth.isAdmin && (
                      <Button
                        size="sm"
                        variant="ghost-danger"
                        title="Remove the lock"
                        aria-label={`Remove the lock of ${l.metric}`}
                        disabled={remove.isPending}
                        onClick={() => {
                          if (
                            window.confirm(
                              `Remove the lock of ${l.metric}? It then accepts every type, and once it holds data it cannot be locked again.`,
                            )
                          )
                            remove.mutate(l.metric)
                        }}
                      >
                        <IconTrash size={16} />
                      </Button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </Table>
          {remove.isError && (
            <Alert variant="danger" className="m-3">
              {errorText(remove.error)}
            </Alert>
          )}
        </Card>
        <div className="kx-split-side">
          {auth.isAdmin ? (
            <LockForm refresh={refresh} />
          ) : (
            <Card>
              <Card.Body className="text-secondary">Only an administrator can lock a metric.</Card.Body>
            </Card>
          )}
          <Card>
            <Card.Body className="small text-secondary">
              Lock a metric before its first value arrives: one that already holds data cannot be locked. The lock
              applies on every server, to the API, connectors and imports.
            </Card.Body>
          </Card>
        </div>
      </div>
    </>
  )
}

function LockForm({ refresh }: { refresh: () => Promise<unknown> }) {
  const [metric, setMetric] = useState('')
  const [type, setType] = useState<DataType>('number')
  const save = useMutation({
    mutationFn: () => api.lockType({ metric: metric.trim(), type }),
    onSuccess: async () => {
      setMetric('')
      await refresh()
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title className="mb-0">Lock a new metric</Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <Form.Group controlId="kx-lock-metric" className="mb-2">
            <HelpLabel topic="typeLock">Metric</HelpLabel>
            <Form.Control
              className="font-monospace"
              placeholder="line1.energy.kwh"
              value={metric}
              onChange={(e) => setMetric(e.target.value)}
              required
            />
          </Form.Group>
          <Form.Group controlId="kx-lock-type" className="mb-3">
            <Form.Label>Accepts</Form.Label>
            <Select value={type} onChange={(e) => setType(e.target.value as DataType)}>
              {(Object.keys(TYPES) as DataType[]).map((t) => (
                <option key={t} value={t}>
                  {TYPES[t].label}
                </option>
              ))}
            </Select>
            <Form.Text>{TYPES[type].example}</Form.Text>
          </Form.Group>
          {save.isError && <Alert variant="danger">{errorText(save.error)}</Alert>}
          <Button type="submit" disabled={save.isPending || !metric.trim()}>
            {save.isPending ? 'Locking…' : 'Lock metric'}
          </Button>
        </Form>
      </Card.Body>
    </Card>
  )
}
