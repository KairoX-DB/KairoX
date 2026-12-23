// Security → Certificates: client-certificate login. Upload the CA that signs
// the client certificates, choose the mode, and map certificates to users or
// API keys. A pasted certificate can be checked before mapping it.

import { IconCertificate, IconTrash, IconUpload } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Alert, Badge, Button, Card, Form, Table } from 'react-bootstrap'
import { type CertField, type CertMode, api } from '../api/client.ts'
import { SubPageHeader } from '../components/SectionLayout.tsx'
import { Select } from '../components/Select.tsx'
import { AdminOnly, Split, errorText } from './Security.tsx'

const MODES: { value: CertMode; label: string; text: string }[] = [
  { value: 'off', label: 'Off', text: 'Clients are not asked for a certificate.' },
  {
    value: 'optional',
    label: 'Optional',
    text: 'A client with a mapped certificate is signed in by it. Passwords and API keys keep working.',
  },
  {
    value: 'required',
    label: 'Required',
    text: 'Every request must come with a certificate the CA trusts (requests from this server itself excepted). A password or API key may still name the user.',
  },
]

const FIELDS: { value: CertField; label: string; placeholder: string; help: string }[] = [
  {
    value: 'subject',
    label: 'Subject',
    placeholder: 'line1-collector  or  CN=line1-collector, O=Plant',
    help: 'The common name alone, or the full subject.',
  },
  {
    value: 'san',
    label: 'Alternative name',
    placeholder: 'collector1.plant.local',
    help: 'A DNS name, e-mail address, URI or IP address in the certificate.',
  },
  {
    value: 'fingerprint',
    label: 'Fingerprint',
    placeholder: '64 hex digits (SHA-256)',
    help: 'Matches this one certificate only.',
  },
]

function readFile(f: File): Promise<string> {
  return f.text()
}

function CaCard() {
  const client = useQueryClient()
  const view = useQuery({ queryKey: ['certauth'], queryFn: api.certAuth })
  const update = useMutation({
    mutationFn: api.updateCertAuth,
    onSuccess: (v) => client.setQueryData(['certauth'], v),
  })
  const v = view.data
  return (
    <Card>
      <Card.Header>
        <Card.Title>
          <IconCertificate size={18} className="me-1" />
          Trusted CA and mode
        </Card.Title>
      </Card.Header>
      <Card.Body>
        {v && !v.https && (
          <Alert variant="warning" className="py-2">
            This server does not use HTTPS, so browsers and clients cannot send certificates. Set the HTTPS
            certificate under Settings → Web server first.
          </Alert>
        )}
        <Form.Label>Certificate authority</Form.Label>
        {v?.ca.length ? (
          v.ca.map((c) => (
            <div key={c.fingerprint} className="small mb-1">
              <span className="fw-semibold">{c.common_name || c.subject}</span>
              <span className="text-secondary"> · valid until {new Date(c.not_after).toLocaleDateString()}</span>
            </div>
          ))
        ) : (
          <div className="text-secondary small mb-1">None uploaded.</div>
        )}
        <Form.Group controlId="ca-file" className="mb-3">
          <Form.Label className="btn btn-outline-secondary btn-sm mt-1 mb-0">
            <IconUpload size={16} className="me-1" />
            {v?.ca.length ? 'Replace CA…' : 'Upload CA…'}
          </Form.Label>
          <Form.Control
            type="file"
            accept=".pem,.crt,.cer"
            className="d-none"
            onChange={async (e) => {
              const f = (e.target as HTMLInputElement).files?.[0]
              if (f) update.mutate({ ca_pem: await readFile(f) })
              ;(e.target as HTMLInputElement).value = ''
            }}
          />
          <Form.Text as="div">
            The PEM certificate (<code>-----BEGIN CERTIFICATE-----</code>) of the CA that signs your client
            certificates. Not its private key.
          </Form.Text>
        </Form.Group>
        <Form.Label>Mode</Form.Label>
        {MODES.map((m) => (
          <Form.Check
            key={m.value}
            type="radio"
            id={`cert-mode-${m.value}`}
            name="cert-mode"
            className="mb-1"
            checked={v?.mode === m.value}
            disabled={update.isPending || (!v?.ca.length && m.value !== 'off')}
            onChange={() => {
              if (m.value === 'required' && !confirm('Require certificates? Clients without one are refused at once.'))
                return
              update.mutate({ mode: m.value })
            }}
            label={
              <>
                <span className="fw-semibold">{m.label}</span>
                <div className="text-secondary small">{m.text}</div>
              </>
            }
          />
        ))}
        {v?.ca.length ? (
          <Button
            variant="link"
            size="sm"
            className="px-0 text-danger"
            disabled={update.isPending}
            onClick={() => {
              if (confirm('Remove the CA? Certificate login turns off.')) update.mutate({ mode: 'off', ca_pem: '' })
            }}
          >
            Remove the CA
          </Button>
        ) : null}
        {update.isError && (
          <Alert variant="danger" className="mt-2 mb-0">
            {errorText(update.error)}
          </Alert>
        )}
        {update.isSuccess && (
          <Alert variant="success" className="mt-2 mb-0 py-2">
            Saved. Every server applies it within a few seconds.
          </Alert>
        )}
      </Card.Body>
    </Card>
  )
}

function NewMapping() {
  const client = useQueryClient()
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const [field, setField] = useState<CertField>('subject')
  const [value, setValue] = useState('')
  const [who, setWho] = useState('')
  const [pem, setPem] = useState('')
  const inspect = useMutation({
    mutationFn: () => api.inspectCertificate(pem),
    onSuccess: (r) => {
      setField('subject')
      setValue(r.certificate.common_name || r.certificate.subject)
    },
  })
  const create = useMutation({
    mutationFn: () => {
      const [kind, name] = who.split(':', 2) as ['user' | 'api_key', string]
      return api.createCertMapping({ field, value: value.trim(), target: { kind, name } })
    },
    onSuccess: () => {
      setValue('')
      inspect.reset()
      return client.invalidateQueries({ queryKey: ['certauth'] })
    },
  })
  const f = FIELDS.find((x) => x.value === field) ?? FIELDS[0]
  const r = inspect.data
  return (
    <Card>
      <Card.Header>
        <Card.Title>Map a certificate</Card.Title>
      </Card.Header>
      <Card.Body>
        <Form.Group className="mb-2" controlId="cm-pem">
          <Form.Label>Check a certificate (optional)</Form.Label>
          <Form.Control
            as="textarea"
            rows={3}
            className="font-monospace small"
            value={pem}
            onChange={(e) => setPem(e.target.value)}
            placeholder="Paste a client certificate (PEM) to read its names and fill in the form"
          />
          <Button
            variant="outline-secondary"
            size="sm"
            className="mt-1"
            disabled={!pem.trim() || inspect.isPending}
            onClick={() => inspect.mutate()}
          >
            Check
          </Button>
        </Form.Group>
        {r && (
          <div className="small mb-2">
            <div>
              <span className="text-secondary">Subject:</span> {r.certificate.subject}
            </div>
            {r.certificate.sans.length > 0 && (
              <div>
                <span className="text-secondary">Alternative names:</span> {r.certificate.sans.join(', ')}
              </div>
            )}
            <div className="font-monospace text-break">
              <span className="text-secondary">SHA-256:</span> {r.certificate.fingerprint}
            </div>
            <div>
              {r.trusted ? (
                <Badge bg="green-lt">trusted by the CA</Badge>
              ) : (
                <Badge bg="red-lt" title={r.trust_error ?? ''}>
                  not trusted: {r.trust_error}
                </Badge>
              )}{' '}
              {r.signs_in_as ? <Badge bg="azure-lt">signs in as {r.signs_in_as}</Badge> : <Badge bg="secondary-lt">not mapped yet</Badge>}
            </div>
          </div>
        )}
        {inspect.isError && (
          <Alert variant="danger" className="py-2">
            {errorText(inspect.error)}
          </Alert>
        )}
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Form.Group className="mb-2" controlId="cm-field">
            <Form.Label>Match on</Form.Label>
            <Select value={field} onChange={(e) => setField(e.target.value as CertField)}>
              {FIELDS.map((x) => (
                <option key={x.value} value={x.value}>
                  {x.label}
                </option>
              ))}
            </Select>
          </Form.Group>
          <Form.Group className="mb-2" controlId="cm-value">
            <Form.Control
              className="font-monospace"
              value={value}
              onChange={(e) => setValue(e.target.value)}
              placeholder={f.placeholder}
              required
            />
            <Form.Text>{f.help}</Form.Text>
          </Form.Group>
          <Form.Group className="mb-2" controlId="cm-who">
            <Form.Label>Signs in as</Form.Label>
            <Select value={who} onChange={(e) => setWho(e.target.value)} required>
              <option value="">Choose a user or API key…</option>
              <optgroup label="Users">
                {users.data?.map((u) => (
                  <option key={u.name} value={`user:${u.name}`}>
                    {u.name}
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
          <Button type="submit" className="w-100 mt-2" disabled={create.isPending || !who || !value.trim()}>
            Add mapping
          </Button>
          {create.isError && (
            <Alert variant="danger" className="mt-2 mb-0">
              {errorText(create.error)}
            </Alert>
          )}
        </Form>
      </Card.Body>
    </Card>
  )
}

export default function CertificatesPage() {
  const client = useQueryClient()
  const view = useQuery({ queryKey: ['certauth'], queryFn: api.certAuth })
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const remove = useMutation({
    mutationFn: api.deleteCertMapping,
    onSuccess: () => client.invalidateQueries({ queryKey: ['certauth'] }),
  })
  const target = (kind: string, name: string) => {
    if (kind === 'api_key') return `key ${keys.data?.find((k) => k.id === name)?.name ?? name}`
    return `user ${users.data?.find((u) => u.name === name)?.name ?? name}`
  }
  const mappings = view.data?.mappings ?? []
  return (
    <AdminOnly>
      <SubPageHeader title="Client certificates" help="securityCertificates">
        Machines and people can sign in with a certificate instead of a password or API key. Upload the CA that
        signs the certificates, then say which certificate is which user or key. Sign-ins by certificate are
        recorded in the audit log.
      </SubPageHeader>
      <Split
        side={
          <>
            <CaCard />
            <NewMapping />
          </>
        }
      >
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Certificate</th>
              <th>Signs in as</th>
              <th>Added</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {mappings.length === 0 && (
              <tr>
                <td colSpan={4} className="text-secondary">
                  No certificates mapped yet.
                </td>
              </tr>
            )}
            {mappings.map((m) => (
              <tr key={m.id}>
                <td>
                  <span className="text-secondary small me-1">{FIELDS.find((f) => f.value === m.field)?.label}</span>
                  <span className="font-monospace text-break">{m.value}</span>
                </td>
                <td>{target(m.target.kind, m.target.name)}</td>
                <td className="text-secondary">{new Date(m.created).toLocaleDateString()}</td>
                <td className="text-end">
                  <Button
                    size="sm"
                    variant="outline-danger"
                    disabled={remove.isPending}
                    onClick={() => {
                      if (confirm('Remove this mapping? The certificate no longer signs anyone in.'))
                        remove.mutate(m.id)
                    }}
                  >
                    <IconTrash size={16} className="me-1" />
                    Remove
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Split>
    </AdminOnly>
  )
}
