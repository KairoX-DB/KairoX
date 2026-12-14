import { IconSignature } from '@tabler/icons-react'
import { useEffect, useRef, useState } from 'react'
import { Alert, Button, Form, Modal } from 'react-bootstrap'
import { setSigner, type SignatureBlock, type SignatureNeed } from '../api/esign.ts'
import { useAuth } from '../auth.tsx'

const WHAT: Record<string, string> = {
  corrections: 'correct stored values',
  deletes: 'delete data',
  settings: 'change settings',
  accounts: 'change users or access',
  restores: 'restore a configuration backup',
}

/**
 * The electronic signature dialog (21 CFR Part 11 / EU GMP Annex 11). It
 * opens whenever the server asks for a signature, for any page.
 */
export default function SignatureDialog() {
  const auth = useAuth()
  const [need, setNeed] = useState<SignatureNeed | null>(null)
  const [password, setPassword] = useState('')
  const [meaning, setMeaning] = useState('')
  const [reason, setReason] = useState('')
  const resolver = useRef<((b: SignatureBlock | null) => void) | null>(null)

  useEffect(() => {
    setSigner(
      (n) =>
        new Promise((resolve) => {
          resolver.current = resolve
          setPassword('')
          setMeaning((m) => m || n.meanings[0] || '')
          setNeed(n)
        }),
    )
    return () => setSigner(null)
  }, [])

  const finish = (b: SignatureBlock | null) => {
    resolver.current?.(b)
    resolver.current = null
    setNeed(null)
    setPassword('')
    if (b) setReason('')
  }

  const p = auth.status?.principal
  const who = p?.kind === 'user' ? `${p.full_name ?? p.name} (${p.name})` : 'Built-in administrator (admin)'
  const ok = password.length > 0 && meaning && reason.trim().length > 0

  return (
    <Modal show={need !== null} onHide={() => finish(null)} centered>
      <Form
        onSubmit={(e) => {
          e.preventDefault()
          if (ok) finish({ password, meaning, reason: reason.trim() })
        }}
      >
        <Modal.Header closeButton>
          <Modal.Title>
            <IconSignature size={20} className="me-2" />
            Electronic signature
          </Modal.Title>
        </Modal.Header>
        <Modal.Body>
          <p className="mb-3">
            To {WHAT[need?.action ?? ''] ?? 'do this'}, sign as <strong>{who}</strong>. Your signature, with its meaning,
            reason and time, is kept in the audit log and cannot be changed.
          </p>
          {need?.error && <Alert variant="danger">{need.error}</Alert>}
          <Form.Group className="mb-3" controlId="esign-meaning">
            <Form.Label>Meaning</Form.Label>
            <Form.Select value={meaning} onChange={(e) => setMeaning(e.target.value)}>
              {need?.meanings.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </Form.Select>
          </Form.Group>
          <Form.Group className="mb-3" controlId="esign-reason">
            <Form.Label>Reason</Form.Label>
            <Form.Control
              as="textarea"
              rows={2}
              maxLength={500}
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              placeholder="Why, e.g. a change request or deviation number"
            />
          </Form.Group>
          <Form.Group controlId="esign-password">
            <Form.Label>Your password</Form.Label>
            <Form.Control
              type="password"
              autoComplete="current-password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoFocus
            />
          </Form.Group>
        </Modal.Body>
        <Modal.Footer>
          <Button variant="secondary" onClick={() => finish(null)}>
            Cancel
          </Button>
          <Button type="submit" disabled={!ok}>
            Sign
          </Button>
        </Modal.Footer>
      </Form>
    </Modal>
  )
}
