import { IconBolt, IconCpu, IconFlame, IconHourglass, IconServer2, type Icon } from '@tabler/icons-react'
import { useQuery } from '@tanstack/react-query'
import type { ReactNode } from 'react'
import { Button, Modal } from 'react-bootstrap'
import { api } from '../api/client.ts'
import { docsUrl } from '../help/docsUrl.ts'

function Fact({ icon: I, title, children }: { icon: Icon; title: string; children: ReactNode }) {
  return (
    <li>
      <span className="kx-beast-icon">
        <I size={20} aria-hidden="true" />
      </span>
      <div>
        <div className="fw-semibold">{title}</div>
        <div className="kx-sub">{children}</div>
      </div>
    </li>
  )
}

/** Says what beast mode does before it is turned on. */
export default function BeastModeDialog({
  show,
  servers,
  onCancel,
  onConfirm,
}: {
  show: boolean
  /** Servers in the cluster; 1 without one. */
  servers: number
  onCancel: () => void
  onConfirm: () => void
}) {
  const stats = useQuery({ queryKey: ['stats', '15m'], queryFn: () => api.stats('15m'), enabled: show })
  // Not the host's count: a container may have a CPU limit.
  const cpus = stats.data?.host?.usable_cpus
  const cores =
    servers > 1 || !cpus ? 'Uses every CPU core' : cpus === 1 ? 'Uses the 1 CPU core it has' : `Uses all ${cpus} CPU cores`
  return (
    <Modal show={show} onHide={onCancel} centered aria-labelledby="kx-beast-title" contentClassName="kx-beast">
      <Modal.Body>
        <span className="kx-beast-flame">
          <IconFlame size={34} aria-hidden="true" />
        </span>
        <h2 id="kx-beast-title">Turn on beast mode?</h2>
        <p className="kx-sub">Charts over years of history load faster.</p>
        <ul>
          {servers > 1 && (
            <Fact icon={IconServer2} title={`Turns on for all ${servers} servers`}>
              This server changes at once, the others within about 30 seconds.
            </Fact>
          )}
          <Fact icon={IconCpu} title={cores}>
            A long query aggregates on every core KairoX may use, so CPU use can reach 100% while it runs.
            {servers > 1 && cpus ? ` This server has ${cpus}.` : ''}
          </Fact>
          <Fact icon={IconHourglass} title="Long queries wait in line">
            {servers > 1 ? 'Each server runs one at a time' : 'They run one at a time'}, at full speed. Others wait for their turn.
          </Fact>
          <Fact icon={IconBolt} title="Short queries do not wait in that line">
            Everyday dashboards keep working while a long query runs.
          </Fact>
        </ul>
        <p className="kx-sub mb-0">
          Works best on history packed by the Compress history job. You can turn it off here at any time.{' '}
          <a href={docsUrl('guides/beast-mode/')} target="_blank" rel="noopener noreferrer">
            Read more
          </a>
        </p>
      </Modal.Body>
      <Modal.Footer>
        <Button variant="secondary" onClick={onCancel}>
          Not now
        </Button>
        <Button onClick={onConfirm} autoFocus>
          <IconFlame size={17} className="me-1" aria-hidden="true" />
          Turn on
        </Button>
      </Modal.Footer>
    </Modal>
  )
}
