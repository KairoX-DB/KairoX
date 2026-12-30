// Everything that was sent with one event, on the Events page and beside a chart.

import { IconX } from '@tabler/icons-react'
import type { ReactNode } from 'react'
import { Card } from 'react-bootstrap'
import type { EventRecord } from '../api/client.ts'
import { eventTime } from './format.ts'

export function EventDetails({ e, close }: { e: EventRecord; close: () => void }) {
  const rows: [string, ReactNode][] = [
    ['Time', eventTime(e.time)],
    ['Time as sent (UTC)', e.time],
    ['Source', e.source],
    ['Severity', e.severity],
    ['Category', e.category],
    ['Type', e.type],
    ['Value', e.value === undefined ? undefined : String(e.value)],
    ['User', e.user],
    ['Station', e.station],
    ['Stream', e.stream],
    ['Id', e.id],
    ['Received', e.received && eventTime(e.received)],
    ...Object.entries(e.attributes ?? {}).map(([k, v]): [string, ReactNode] => [
      k,
      typeof v === 'string' ? v : JSON.stringify(v),
    ]),
  ]
  return (
    <Card className="kx-events-detail" role="region" aria-label="Event details">
      <Card.Header className="d-flex align-items-center gap-2">
        <Card.Title className="mb-0 text-break">{e.message || e.type || 'Event'}</Card.Title>
        <button type="button" className="kx-icon-btn plain ms-auto" onClick={close} aria-label="Close details">
          <IconX size={16} />
        </button>
      </Card.Header>
      <Card.Body>
        <dl className="mb-0">
          {rows
            .filter(([, v]) => v !== undefined && v !== '')
            .map(([k, v], i) => (
              <div key={`${i} ${k}`} className="mb-2">
                <dt className="small text-secondary fw-normal">{k}</dt>
                <dd className="mb-0 text-break">{v}</dd>
              </div>
            ))}
        </dl>
      </Card.Body>
    </Card>
  )
}
