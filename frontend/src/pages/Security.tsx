// Security section: one sub-page per part, each a single view (lists scroll inside their card).
//   /security           overview: access mode, counts, getting started
//   /security/users     local users
//   /security/groups    groups of users
//   /security/rules     metric access rules, and a "test access" tool
//   /security/keys      API keys for applications
//   /security/audit     audit log
//   /security/account   your own password

import { IconCopy, IconDownload, IconKey, IconLockOpen, IconSignature, IconTrash } from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useMemo, useState } from 'react'
import { Alert, Badge, Button, Card, Form, InputGroup, Table } from 'react-bootstrap'
import { Link } from 'react-router'
import {
  type AccessMode,
  type AclRule,
  type ApiKey,
  ApiError,
  type AuditEvent,
  type AuditOutcome,
  type CheckSubject,
  type Permission,
  type Signature,
  type User,
  api,
} from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { Help } from '../components/Help.tsx'
import { NeedsAdmin, SubPageHeader } from '../components/SectionLayout.tsx'
import { Select } from '../components/Select.tsx'
import { csvCell } from '../security/csv.ts'
import { earliestDate, expiryState, expiryText, fromDateInput, latestDate, toDateInput } from '../security/expiry.ts'
import { formatTags, parseSeries, parseTags } from '../security/tags.ts'

export const errorText = (e: unknown) => (e instanceof ApiError ? e.errors.join('; ') || e.message : String(e))

const PERMISSIONS: { value: Permission; label: string }[] = [
  { value: 'read', label: 'Read' },
  { value: 'write', label: 'Write' },
  { value: 'read_write', label: 'Read and write' },
]
const permLabel = (p: Permission) => PERMISSIONS.find((x) => x.value === p)?.label ?? p

const MODE_TEXT: Record<AccessMode, { title: string; text: string; rules: string }> = {
  passwordless: {
    title: 'Passwordless',
    text: 'Anyone who can reach the server can read and write every metric. Only the security and admin pages need a sign-in.',
    rules: 'Rules are kept but not enforced in passwordless mode. Switch to mixed or authenticated mode to use them.',
  },
  mixed: {
    title: 'Mixed',
    text: 'Metrics are open to everyone, except metrics named by a rule: those need a user or API key the rules allow.',
    rules: 'A metric becomes protected as soon as any rule names it. Metrics no rule names stay open to everyone.',
  },
  authenticated: {
    title: 'Authenticated',
    text: 'Every request needs a user or an API key. Users see and write only the metrics their rules (or their groups’ rules) grant.',
    rules: 'Nothing is allowed until a rule grants it. Administrators and unrestricted API keys can still reach every metric.',
  },
}

/** `*` matches any run of characters, like the server's patterns. */
function patternMatches(pattern: string, metric: string) {
  const re = new RegExp(`^${pattern.split('*').map((s) => s.replace(/[.+?^${}()|[\]\\]/g, '\\$&')).join('.*')}$`)
  return re.test(metric)
}

function Dot({ color }: { color: string }) {
  return <span className="kx-dot d-inline-block me-1" style={{ background: color }} aria-hidden="true" />
}

/** Renders `children` for administrators only. */
export function AdminOnly({ children }: { children: ReactNode }) {
  const auth = useAuth()
  if (!auth.status) return null
  if (auth.isAdmin) return <>{children}</>
  return <NeedsAdmin />
}

/** A table card on the left and forms stacked on the right; both scroll on their own. */
export function Split({ children, side }: { children: ReactNode; side: ReactNode }) {
  return (
    <div className="kx-split">
      <Card className="kx-split-main">{children}</Card>
      <div className="kx-split-side">{side}</div>
    </div>
  )
}

// ---------------------------------------------------------------- overview

function Count({ label, value, to }: { label: string; value?: number; to: string }) {
  return (
    <Link to={to} className="kx-glass kx-panel text-decoration-none">
      <div className="text-secondary small text-uppercase">{label}</div>
      <div className="kx-display kx-num" style={{ fontSize: 30, color: 'var(--kx-text)' }}>
        {value ?? '–'}
      </div>
    </Link>
  )
}

export function SecurityOverview() {
  const auth = useAuth()
  const admin = auth.isAdmin
  const users = useQuery({ queryKey: ['users'], queryFn: api.users, enabled: admin })
  const groups = useQuery({ queryKey: ['groups'], queryFn: api.groups, enabled: admin })
  const rules = useQuery({ queryKey: ['rules'], queryFn: api.rules, enabled: admin })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys, enabled: admin })
  if (!auth.status) return null
  const mode = MODE_TEXT[auth.status.access_mode]
  return (
    <>
      <SubPageHeader title="Security" help="security">Who may sign in, and who may read or write which metrics.</SubPageHeader>
      <Card className="mb-3">
        <Card.Body>
          <div className="text-secondary small text-uppercase">Access mode</div>
          <div className="h3 mb-1">{mode.title}</div>
          <div className="text-secondary">
            {mode.text} Change it with <code>access_mode</code> in the <code>[security]</code> section of the
            configuration.
          </div>
        </Card.Body>
      </Card>
      {admin ? (
        <>
          <div className="kx-sec-counts mb-3">
            <Count label="Users" value={users.data?.length} to="/security/users" />
            <Count label="Groups" value={groups.data?.length} to="/security/groups" />
            <Count label="Access rules" value={rules.data?.length} to="/security/rules" />
            <Count label="API keys" value={keys.data?.length} to="/security/keys" />
          </div>
          <Card>
            <Card.Header>
              <Card.Title>Getting started</Card.Title>
            </Card.Header>
            <Card.Body>
              <ol className="mb-0">
                <li>
                  <Link to="/security/groups">Create groups</Link> for teams that need the same metrics, such as
                  “operators” or “finance”.
                </li>
                <li>
                  <Link to="/security/users">Add users</Link> and put them in groups. Make someone an administrator
                  only if they manage KairoX itself.
                </li>
                <li>
                  <Link to="/security/rules">Add access rules</Link>: a group or user, the metrics (
                  <code>plant1.*</code>), and read, write or both. Use “Test access” to check the result.
                </li>
                <li>
                  Give applications and collectors an <Link to="/security/keys">API key</Link>, limited to the metrics
                  they write.
                </li>
                <li>
                  Every change and every refused request is in the <Link to="/security/audit">audit log</Link>.
                </li>
              </ol>
            </Card.Body>
          </Card>
        </>
      ) : (
        <Card>
          <Card.Body>
            You are signed in as <strong>{auth.userName}</strong>.{' '}
            <Link to="/security/account">Change your password</Link>.
          </Card.Body>
        </Card>
      )}
    </>
  )
}

// ---------------------------------------------------------------- users

function GroupPicker({ value, onChange }: { value: string[]; onChange: (v: string[]) => void }) {
  const groups = useQuery({ queryKey: ['groups'], queryFn: api.groups })
  if (groups.data?.length === 0)
    return (
      <div className="text-secondary small">
        No groups yet. <Link to="/security/groups">Create one</Link> first.
      </div>
    )
  return (
    <div className="kx-checklist">
      {groups.data?.map((g) => (
        <Form.Check
          key={g.name}
          id={`grp-${g.name}`}
          label={
            <>
              {g.name}
              {g.description && <span className="text-secondary small"> · {g.description}</span>}
            </>
          }
          checked={value.includes(g.name)}
          onChange={(e) => onChange(e.target.checked ? [...value, g.name] : value.filter((x) => x !== g.name))}
        />
      ))}
    </div>
  )
}

function useRefreshAccounts() {
  const client = useQueryClient()
  return () => Promise.all(['users', 'groups', 'rules'].map((k) => client.invalidateQueries({ queryKey: [k] })))
}

function NewUserForm() {
  const refresh = useRefreshAccounts()
  const auth = useAuth()
  const minLen = auth.status?.policy.password_min_length ?? 12
  const [name, setName] = useState('')
  const [fullName, setFullName] = useState('')
  const [password, setPassword] = useState('')
  const [admin, setAdmin] = useState(false)
  const [groups, setGroups] = useState<string[]>([])
  const create = useMutation({
    mutationFn: () => api.createUser({ name: name.trim(), full_name: fullName.trim(), password, admin, groups }),
    onSuccess: () => {
      setName('')
      setFullName('')
      setPassword('')
      setAdmin(false)
      setGroups([])
      return refresh()
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title>New user</Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Form.Group className="mb-2" controlId="nu-name">
            <Form.Label>User name</Form.Label>
            <Form.Control
              value={name}
              onChange={(e) => setName(e.target.value.toLowerCase())}
              placeholder="e.g. jane.doe"
              pattern="[a-z0-9][a-z0-9._\-]{0,63}"
              title="Lowercase letters, digits, '.', '_' or '-'"
              autoComplete="off"
              required
            />
          </Form.Group>
          <Form.Group className="mb-2" controlId="nu-full">
            <Form.Label>Full name</Form.Label>
            <Form.Control
              value={fullName}
              maxLength={200}
              onChange={(e) => setFullName(e.target.value)}
              placeholder="e.g. Jane Doe (shown with electronic signatures)"
              autoComplete="off"
            />
          </Form.Group>
          <Form.Group className="mb-2" controlId="nu-pass">
            <Form.Label>Password ({minLen}+ characters)</Form.Label>
            <Form.Control
              type="password"
              value={password}
              minLength={minLen}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete="new-password"
              required
            />
          </Form.Group>
          <Form.Label className="mb-1">Groups</Form.Label>
          <GroupPicker value={groups} onChange={setGroups} />
          <Form.Check
            type="switch"
            id="nu-admin"
            className="mt-2"
            label="Administrator (may do everything, including this page)"
            checked={admin}
            onChange={(e) => setAdmin(e.target.checked)}
          />
          <Button type="submit" className="w-100 mt-3" disabled={create.isPending}>
            Create user
          </Button>
          {create.isError && (
            <Alert variant="danger" className="mt-2 mb-0">
              {errorText(create.error)}
            </Alert>
          )}
          {create.isSuccess && (
            <Alert variant="success" className="mt-2 mb-0">
              User {create.data.name} created. Give them the password; they can change it under their account.
            </Alert>
          )}
        </Form>
      </Card.Body>
    </Card>
  )
}

function EditUserForm({ user, onClose }: { user: User; onClose: () => void }) {
  const refresh = useRefreshAccounts()
  const auth = useAuth()
  const [admin, setAdmin] = useState(user.admin)
  const [disabled, setDisabled] = useState(user.disabled)
  const [groups, setGroups] = useState<string[]>(user.groups)
  const [password, setPassword] = useState('')
  const [fullName, setFullName] = useState(user.full_name ?? '')
  const save = useMutation({
    mutationFn: () =>
      api.updateUser(user.name, { full_name: fullName.trim(), admin, disabled, groups, password: password || undefined }),
    onSuccess: () => {
      setPassword('')
      return refresh()
    },
  })
  const remove = useMutation({
    mutationFn: () => api.deleteUser(user.name),
    onSuccess: async () => {
      await refresh()
      onClose()
    },
  })
  const self = auth.userName === user.name
  return (
    <Card>
      <Card.Header className="d-flex justify-content-between align-items-center">
        <Card.Title className="mb-0">{user.name}</Card.Title>
        <Button size="sm" variant="link" onClick={onClose}>
          New user instead
        </Button>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <Form.Group className="mb-2" controlId="eu-full">
            <Form.Label>Full name</Form.Label>
            <Form.Control value={fullName} maxLength={200} onChange={(e) => setFullName(e.target.value)} />
          </Form.Group>
          <Form.Label className="mb-1">Groups</Form.Label>
          <GroupPicker value={groups} onChange={setGroups} />
          <Form.Check
            type="switch"
            id="eu-admin"
            className="mt-2"
            label="Administrator"
            checked={admin}
            disabled={self}
            onChange={(e) => setAdmin(e.target.checked)}
          />
          <Form.Check
            type="switch"
            id="eu-disabled"
            label="Disabled (cannot sign in; signed out at once)"
            checked={disabled}
            disabled={self}
            onChange={(e) => setDisabled(e.target.checked)}
          />
          <Form.Group className="mt-2" controlId="eu-pass">
            <Form.Label>Reset password (leave empty to keep)</Form.Label>
            <Form.Control
              type="password"
              value={password}
              minLength={12}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete="new-password"
            />
          </Form.Group>
          <UserAccess user={user} />
          <div className="d-flex gap-2 mt-3">
            <Button type="submit" className="flex-fill" disabled={save.isPending}>
              Save
            </Button>
            <Button
              variant="outline-danger"
              disabled={remove.isPending || self}
              onClick={() => {
                if (confirm(`Delete the user "${user.name}" and the access rules for them? This cannot be undone.`))
                  remove.mutate()
              }}
            >
              <IconTrash size={16} className="me-1" />
              Delete
            </Button>
          </div>
          {(save.isError || remove.isError) && (
            <Alert variant="danger" className="mt-2 mb-0">
              {errorText(save.error ?? remove.error)}
            </Alert>
          )}
          {save.isSuccess && (
            <Alert variant="success" className="mt-2 mb-0">
              Saved.
            </Alert>
          )}
        </Form>
      </Card.Body>
    </Card>
  )
}

/**
 * What a user may read and write: the union of the rules for the user and
 * for each of its groups (rules only grant, so nothing a group gives is
 * taken away).
 */
function UserAccess({ user }: { user: User }) {
  const rules = useQuery({ queryKey: ['rules'], queryFn: api.rules })
  const mine = (rules.data ?? []).filter(
    (r) =>
      (r.subject.kind === 'user' && r.subject.name === user.name) ||
      (r.subject.kind === 'group' && user.groups.includes(r.subject.name)),
  )
  return (
    <div className="mt-3">
      <Form.Label className="mb-1">Metric access</Form.Label>
      {user.admin ? (
        <div className="small text-secondary">Administrators may read and write every metric.</div>
      ) : mine.length === 0 ? (
        <div className="small text-secondary">
          No rules for {user.name} or their groups yet. <Link to="/security/rules">Add a rule</Link>.
        </div>
      ) : (
        <div className="kx-useraccess">
          {mine.map((r) => (
            <div key={r.id} className="small d-flex gap-2 align-items-baseline">
              <span className="fw-semibold" style={{ minWidth: 96 }}>
                {permLabel(r.permission)}
              </span>
              <span className="font-monospace text-truncate">{r.pattern === '*' ? 'all metrics' : r.pattern}</span>
              <span className="text-secondary ms-auto text-nowrap">
                {r.subject.kind === 'group' ? `from group ${r.subject.name}` : 'own rule'}
              </span>
            </div>
          ))}
          <div className="small text-secondary mt-1">
            The user may do what any of these allows: their own rules and their groups&apos; rules add up.{' '}
            <Link to="/security/rules">Edit rules</Link>
          </div>
        </div>
      )}
    </div>
  )
}

/** Accounts locked after failed sign-ins, by name. */
function useLockouts() {
  const client = useQueryClient()
  const lockouts = useQuery({ queryKey: ['lockouts'], queryFn: api.lockouts, refetchInterval: 30_000 })
  const unlock = useMutation({
    mutationFn: api.unlockAccount,
    onSuccess: () => client.invalidateQueries({ queryKey: ['lockouts'] }),
  })
  const locked = new Map((lockouts.data ?? []).map((l) => [l.user, l]))
  return { locked, unlock }
}

const untilText = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })

export function UsersPage() {
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const [selected, setSelected] = useState<string | null>(null)
  const user = users.data?.find((u) => u.name === selected)
  const { locked, unlock } = useLockouts()
  const admin = locked.get('admin')
  return (
    <AdminOnly>
      <SubPageHeader title="Users" help="securityUsers">
        People who sign in with a user name and password. Click a user to change them. The built-in{' '}
        <code>admin</code> account is not listed. After too many wrong passwords an account is locked for a while
        (Settings, Security); unlock it here.
      </SubPageHeader>
      {admin && (
        <Alert variant="warning" className="d-flex align-items-center gap-2">
          <span>
            The built-in <code>admin</code> account is locked until {untilText(admin.locked_until)} after failed sign-ins
            {admin.source ? ` from ${admin.source}` : ''}.
          </span>
          <Button size="sm" variant="outline-dark" className="ms-auto" onClick={() => unlock.mutate('admin')}>
            <IconLockOpen size={16} className="me-1" />
            Unlock
          </Button>
        </Alert>
      )}
      {unlock.isError && <Alert variant="danger">{errorText(unlock.error)}</Alert>}
      <Split
        side={user ? <EditUserForm key={user.name} user={user} onClose={() => setSelected(null)} /> : <NewUserForm />}
      >
        <Table responsive hover className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Name</th>
              <th>Role</th>
              <th>Groups</th>
              <th>Status</th>
              <th>Created</th>
            </tr>
          </thead>
          <tbody>
            {users.data?.length === 0 && (
              <tr>
                <td colSpan={5} className="text-secondary">
                  No users yet. Create the first one on the right.
                </td>
              </tr>
            )}
            {users.data?.map((u) => (
              <tr
                key={u.name}
                onClick={() => setSelected(u.name)}
                className={u.name === selected ? 'table-active' : undefined}
                style={{ cursor: 'pointer' }}
              >
                <td className="fw-semibold">{u.name}</td>
                <td>{u.admin ? <Badge bg="primary-lt">Administrator</Badge> : 'User'}</td>
                <td className="text-secondary">{u.groups.join(', ') || '–'}</td>
                <td>
                  {locked.has(u.name) ? (
                    <span className="d-inline-flex align-items-center gap-2">
                      <span>
                        <Dot color="var(--kx-warn)" />
                        Locked until {untilText(locked.get(u.name)!.locked_until)}
                      </span>
                      <Button
                        size="sm"
                        variant="outline-secondary"
                        disabled={unlock.isPending}
                        onClick={(e) => {
                          e.stopPropagation()
                          unlock.mutate(u.name)
                        }}
                      >
                        <IconLockOpen size={14} className="me-1" />
                        Unlock
                      </Button>
                    </span>
                  ) : (
                    <>
                      <Dot color={u.disabled ? 'var(--kx-bad)' : 'var(--kx-ok)'} />
                      {u.disabled ? 'Disabled' : 'Active'}
                    </>
                  )}
                </td>
                <td className="text-secondary">{new Date(u.created).toLocaleDateString()}</td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Split>
    </AdminOnly>
  )
}

// ---------------------------------------------------------------- groups

export function GroupsPage() {
  const refresh = useRefreshAccounts()
  const groups = useQuery({ queryKey: ['groups'], queryFn: api.groups })
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const create = useMutation({
    mutationFn: () => api.createGroup(name.trim(), description.trim()),
    onSuccess: () => {
      setName('')
      setDescription('')
      return refresh()
    },
  })
  const remove = useMutation({ mutationFn: api.deleteGroup, onSuccess: refresh })
  return (
    <AdminOnly>
      <SubPageHeader title="Groups" help="securityGroups">
        Give a group access once, and every member gets it. Add people to groups on the Users page.
      </SubPageHeader>
      <Split
        side={
          <Card>
            <Card.Header>
              <Card.Title>New group</Card.Title>
            </Card.Header>
            <Card.Body>
              <Form
                onSubmit={(e) => {
                  e.preventDefault()
                  create.mutate()
                }}
              >
                <Form.Group className="mb-2" controlId="ng-name">
                  <Form.Label>Name</Form.Label>
                  <Form.Control
                    value={name}
                    onChange={(e) => setName(e.target.value.toLowerCase())}
                    placeholder="e.g. operators"
                    pattern="[a-z0-9][a-z0-9._\-]{0,63}"
                    title="Lowercase letters, digits, '.', '_' or '-'"
                    required
                  />
                </Form.Group>
                <Form.Group className="mb-2" controlId="ng-desc">
                  <Form.Label>Description (optional)</Form.Label>
                  <Form.Control
                    value={description}
                    maxLength={500}
                    onChange={(e) => setDescription(e.target.value)}
                    placeholder="e.g. Line 1 operators"
                  />
                </Form.Group>
                <Button type="submit" className="w-100 mt-2" disabled={create.isPending}>
                  Create group
                </Button>
                {(create.isError || remove.isError) && (
                  <Alert variant="danger" className="mt-2 mb-0">
                    {errorText(create.error ?? remove.error)}
                  </Alert>
                )}
              </Form>
            </Card.Body>
          </Card>
        }
      >
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Name</th>
              <th>Description</th>
              <th>Members</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {groups.data?.length === 0 && (
              <tr>
                <td colSpan={4} className="text-secondary">
                  No groups yet.
                </td>
              </tr>
            )}
            {groups.data?.map((g) => (
              <tr key={g.name}>
                <td className="fw-semibold">{g.name}</td>
                <td className="text-secondary">{g.description || '–'}</td>
                <td>
                  {g.members?.length ? (
                    <span title={g.members.join(', ')}>
                      {g.members.length} ·{' '}
                      <span className="text-secondary">
                        {g.members.slice(0, 4).join(', ')}
                        {g.members.length > 4 && '…'}
                      </span>
                    </span>
                  ) : (
                    <span className="text-secondary">none</span>
                  )}
                </td>
                <td className="text-end">
                  <Button
                    size="sm"
                    variant="outline-danger"
                    disabled={remove.isPending}
                    onClick={() => {
                      if (
                        confirm(
                          `Delete the group "${g.name}"? Its access rules are deleted and its ${g.members?.length ?? 0} members lose what it gave them.`,
                        )
                      )
                        remove.mutate(g.name)
                    }}
                  >
                    <IconTrash size={16} className="me-1" />
                    Delete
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

// ---------------------------------------------------------------- rules

/** Optional tag conditions of a rule, typed as `site=plant1|plant2, line=a`. */
function TagsField({
  id,
  value,
  onChange,
  error,
}: {
  id: string
  value: string
  onChange: (v: string) => void
  error?: string
}) {
  return (
    <Form.Group className="mb-2" controlId={id}>
      <Form.Label>Only series with (optional)</Form.Label>
      <Form.Control
        className="font-monospace"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder="e.g. site=plant1"
        isInvalid={!!error}
      />
      {error ? (
        <Form.Control.Feedback type="invalid">{error}</Form.Control.Feedback>
      ) : (
        <Form.Text>
          Leave empty for every series. Separate tags with commas and values with <code>|</code>:{' '}
          <code>site=plant1|plant2, line=a</code> allows series of plant 1 or 2 on line a only. Queries, listings and
          exports then show only those series, and writes of other series are refused.
        </Form.Text>
      )}
    </Form.Group>
  )
}

function AddRule({ metrics }: { metrics: string[] }) {
  const client = useQueryClient()
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const groups = useQuery({ queryKey: ['groups'], queryFn: api.groups })
  const [who, setWho] = useState('')
  const [pattern, setPattern] = useState('')
  const [permission, setPermission] = useState<Permission>('read')
  const [tagText, setTagText] = useState('')
  const parsed = parseTags(tagText)
  const matching = useMemo(() => {
    const p = pattern.trim()
    return p ? metrics.filter((m) => patternMatches(p, m)) : []
  }, [pattern, metrics])
  const create = useMutation({
    mutationFn: () => {
      const [kind, name] = who.split(':', 2) as ['user' | 'group', string]
      return api.createRule({ subject: { kind, name }, pattern: pattern.trim(), permission, tags: parsed.tags })
    },
    onSuccess: () => {
      setPattern('')
      setTagText('')
      return client.invalidateQueries({ queryKey: ['rules'] })
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title>Add a rule</Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Form.Group className="mb-2" controlId="ar-who">
            <Form.Label>Who</Form.Label>
            <Select value={who} onChange={(e) => setWho(e.target.value)} required>
              <option value="">Choose a group or user…</option>
              <optgroup label="Groups">
                {groups.data?.map((g) => (
                  <option key={g.name} value={`group:${g.name}`}>
                    {g.name}
                  </option>
                ))}
              </optgroup>
              <optgroup label="Users">
                {users.data?.map((u) => (
                  <option key={u.name} value={`user:${u.name}`}>
                    {u.name}
                  </option>
                ))}
              </optgroup>
            </Select>
          </Form.Group>
          <Form.Group className="mb-2" controlId="ar-pattern">
            <Form.Label>Metrics</Form.Label>
            <Form.Control
              value={pattern}
              onChange={(e) => setPattern(e.target.value)}
              placeholder="e.g. plant1.*"
              list="kx-metric-names"
              required
            />
            <Form.Text>
              An exact name (<code>boiler.temp</code>), a prefix (<code>boiler.*</code>) or any pattern with{' '}
              <code>*</code> (<code>*.temp</code>).
              {pattern.trim() && (
                <>
                  {' '}
                  Matches <strong>{matching.length}</strong> existing metric{matching.length === 1 ? '' : 's'}
                  {matching.length > 0 && `: ${matching.slice(0, 3).join(', ')}${matching.length > 3 ? '…' : ''}`}.
                </>
              )}
            </Form.Text>
          </Form.Group>
          <Form.Group className="mb-2" controlId="ar-perm">
            <Form.Label>May</Form.Label>
            <Select value={permission} onChange={(e) => setPermission(e.target.value as Permission)}>
              {PERMISSIONS.map((p) => (
                <option key={p.value} value={p.value}>
                  {p.label}
                </option>
              ))}
            </Select>
          </Form.Group>
          <TagsField id="ar-tags" value={tagText} onChange={setTagText} error={parsed.error} />
          <Button type="submit" className="w-100 mt-2" disabled={create.isPending || !who || !!parsed.error}>
            Add rule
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

function Verdict({ label, ok }: { label: string; ok: boolean }) {
  return (
    <span className="me-3">
      <Dot color={ok ? 'var(--kx-ok)' : 'var(--kx-bad)'} />
      {label}: <strong>{ok ? 'allowed' : 'refused'}</strong>
    </span>
  )
}

function TestAccess() {
  const users = useQuery({ queryKey: ['users'], queryFn: api.users })
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const [who, setWho] = useState('anonymous:')
  const [metric, setMetric] = useState('')
  const [series, setSeries] = useState('')
  const parsed = parseSeries(series)
  const check = useMutation({
    mutationFn: () => {
      const [kind, name] = who.split(':', 2) as [CheckSubject['kind'], string]
      const tags = Object.keys(parsed.tags).length ? parsed.tags : undefined
      return api.checkAccess(kind === 'anonymous' ? { kind } : { kind, name }, metric.trim(), tags)
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title>Test access</Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            check.mutate()
          }}
        >
          <Select className="mb-2" value={who} onChange={(e) => setWho(e.target.value)} aria-label="Who">
            <option value="anonymous:">Anyone (not signed in)</option>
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
          <InputGroup>
            <Form.Control
              value={metric}
              onChange={(e) => setMetric(e.target.value)}
              placeholder="a metric name"
              list="kx-metric-names"
              aria-label="Metric"
              required
            />
            <Button type="submit" variant="outline-primary" disabled={check.isPending || !!parsed.error}>
              Check
            </Button>
          </InputGroup>
          <Form.Control
            className="mt-2 font-monospace"
            value={series}
            onChange={(e) => setSeries(e.target.value)}
            placeholder="series tags (optional), e.g. site=plant1"
            aria-label="Series tags"
            isInvalid={!!parsed.error}
          />
          {parsed.error && <Form.Control.Feedback type="invalid">{parsed.error}</Form.Control.Feedback>}
        </Form>
        {check.data && (
          <div className="mt-2">
            <Verdict label="Read" ok={check.data.read} />
            <Verdict label="Write" ok={check.data.write} />
            {check.data.read_tags && (
              <div className="small mt-1">
                Reads only series with{' '}
                <span className="font-monospace">{check.data.read_tags.map(formatTags).join(' or ')}</span>
              </div>
            )}
            {check.data.write_tags && (
              <div className="small mt-1">
                Writes only series with{' '}
                <span className="font-monospace">{check.data.write_tags.map(formatTags).join(' or ')}</span>
              </div>
            )}
            <div className="text-secondary small mt-1">{check.data.reason}</div>
          </div>
        )}
        {check.isError && (
          <Alert variant="danger" className="mt-2 mb-0">
            {errorText(check.error)}
          </Alert>
        )}
      </Card.Body>
    </Card>
  )
}

const subjectText = (r: AclRule) => (
  <>
    <Badge bg={r.subject.kind === 'group' ? 'azure-lt' : 'secondary-lt'} className="me-1">
      {r.subject.kind}
    </Badge>
    {r.subject.name}
  </>
)

export function RulesPage() {
  const client = useQueryClient()
  const auth = useAuth()
  const rules = useQuery({ queryKey: ['rules'], queryFn: api.rules })
  const names = useQuery({ queryKey: ['metricnames'], queryFn: () => api.metricNames(), staleTime: 60_000 })
  const remove = useMutation({
    mutationFn: api.deleteRule,
    onSuccess: () => client.invalidateQueries({ queryKey: ['rules'] }),
  })
  const mode = auth.status?.access_mode
  return (
    <AdminOnly>
      <SubPageHeader title="Metric access" help="securityRules">{mode && MODE_TEXT[mode].rules}</SubPageHeader>
      <datalist id="kx-metric-names">
        {names.data?.slice(0, 500).map((n) => (
          <option key={n} value={n} />
        ))}
      </datalist>
      <Split
        side={
          <>
            <AddRule metrics={names.data ?? []} />
            <TestAccess />
          </>
        }
      >
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Who</th>
              <th>Metrics</th>
              <th>Series</th>
              <th>May</th>
              <th>Added</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {rules.data?.length === 0 && (
              <tr>
                <td colSpan={6} className="text-secondary">
                  No rules yet. Add one on the right.
                </td>
              </tr>
            )}
            {rules.data?.map((r) => (
              <tr key={r.id}>
                <td>{subjectText(r)}</td>
                <td className="font-monospace">{r.pattern}</td>
                <td>
                  {r.tags && Object.keys(r.tags).length ? (
                    <span className="font-monospace small">{formatTags(r.tags)}</span>
                  ) : (
                    <span className="text-secondary">all</span>
                  )}
                </td>
                <td>{permLabel(r.permission)}</td>
                <td className="text-secondary">{new Date(r.created).toLocaleDateString()}</td>
                <td className="text-end">
                  <Button
                    size="sm"
                    variant="outline-danger"
                    disabled={remove.isPending}
                    onClick={() => {
                      if (confirm(`Delete the rule for ${r.subject.kind} ${r.subject.name} on ${r.pattern}?`))
                        remove.mutate(r.id)
                    }}
                  >
                    <IconTrash size={16} className="me-1" />
                    Delete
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

// ---------------------------------------------------------------- API keys

function NewKeyForm() {
  const client = useQueryClient()
  const maxDays = useAuth().status?.policy.api_key_max_days ?? 0
  const latest = latestDate(maxDays)
  const [expires, setExpires] = useState('')
  // With a longest key life, a new key expires at the latest allowed date unless another is chosen.
  const expiresValue = expires || latest || ''
  const [name, setName] = useState('')
  // One row per rule; an empty pattern means every metric.
  const [rules, setRules] = useState<{ pattern: string; permission: Permission; tags: string }[]>([
    { pattern: '', permission: 'write', tags: '' },
  ])
  const [secret, setSecret] = useState<{ name: string; value: string } | null>(null)
  const [copied, setCopied] = useState(false)
  const setRule = (i: number, r: Partial<{ pattern: string; permission: Permission; tags: string }>) =>
    setRules((rs) => rs.map((x, j) => (j === i ? { ...x, ...r } : x)))
  const tagError = rules.map((r) => parseTags(r.tags).error).find(Boolean)
  const create = useMutation({
    mutationFn: () =>
      api.createApiKeyRules(
        name.trim(),
        rules.map((r) => ({ pattern: r.pattern.trim() || '*', permission: r.permission, tags: parseTags(r.tags).tags })),
        fromDateInput(expiresValue),
      ),
    onSuccess: (r) => {
      setSecret({ name: r.key.name, value: r.secret })
      setCopied(false)
      setName('')
      setExpires('')
      setRules([{ pattern: '', permission: 'write', tags: '' }])
      return client.invalidateQueries({ queryKey: ['apikeys'] })
    },
  })
  return (
    <Card>
      <Card.Header>
        <Card.Title>
          <IconKey size={18} className="me-1" />
          New API key
        </Card.Title>
      </Card.Header>
      <Card.Body>
        <Form
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Form.Group className="mb-3" controlId="nk-name">
            <Form.Label>Name</Form.Label>
            <Form.Control
              value={name}
              maxLength={100}
              onChange={(e) => setName(e.target.value)}
              placeholder="e.g. collector on line 1"
              required
            />
          </Form.Group>
          <Form.Label className="mb-1">What the key may do</Form.Label>
          <div className="kx-keyrules">
            {rules.map((r, i) => (
              <div key={i}>
                <div className="kx-keyrule">
                  <Form.Control
                    className="font-monospace"
                    value={r.pattern}
                    onChange={(e) => setRule(i, { pattern: e.target.value })}
                    placeholder="all metrics, or plant1.line1.*"
                    list="kx-metric-names"
                    aria-label={`Rule ${i + 1}: metrics`}
                  />
                  <Select
                    value={r.permission}
                    onChange={(e) => setRule(i, { permission: e.target.value as Permission })}
                    aria-label={`Rule ${i + 1}: may`}
                    style={{ width: 150, flex: 'none' }}
                  >
                    {PERMISSIONS.map((p) => (
                      <option key={p.value} value={p.value}>
                        {p.label}
                      </option>
                    ))}
                  </Select>
                  <Button
                    variant="link"
                    className="kx-keyrule-del"
                    aria-label={`Remove rule ${i + 1}`}
                    title="Remove this rule"
                    disabled={rules.length === 1}
                    onClick={() => setRules((rs) => rs.filter((_, j) => j !== i))}
                  >
                    <IconTrash size={16} />
                  </Button>
                </div>
                <Form.Control
                  size="sm"
                  className="font-monospace mt-1"
                  value={r.tags}
                  onChange={(e) => setRule(i, { tags: e.target.value })}
                  placeholder="only series with (optional), e.g. site=plant1"
                  aria-label={`Rule ${i + 1}: only series with`}
                  isInvalid={!!parseTags(r.tags).error}
                />
              </div>
            ))}
          </div>
          <Button
            variant="link"
            size="sm"
            className="px-0 mt-1"
            onClick={() => setRules((rs) => [...rs, { pattern: '', permission: 'read', tags: '' }])}
          >
            + Add a rule
          </Button>
          <Form.Text as="div">
            Leave the metrics empty for every metric. Use one rule per set of metrics, such as{' '}
            <code>plant1.*</code> write and <code>plant2.*</code> read; the key may do what any rule allows. To limit a
            rule to some series, add tags such as <code>site=plant1</code> (several values with <code>|</code>, several
            tags with commas).
          </Form.Text>
          {tagError && (
            <Alert variant="danger" className="mt-2 mb-0 py-2">
              {tagError}
            </Alert>
          )}
          <Form.Group className="mt-3" controlId="nk-expires">
            <Form.Label>Expires on</Form.Label>
            <Form.Control
              type="date"
              value={expiresValue}
              min={earliestDate()}
              max={latest}
              required={maxDays > 0}
              onChange={(e) => setExpires(e.target.value)}
            />
            <Form.Text>
              {maxDays > 0
                ? `Keys must expire within ${maxDays} days (Settings, Security). `
                : 'Leave empty for a key that never expires. '}
              The key stops working at the end of that day; this page warns 14 days before.
            </Form.Text>
          </Form.Group>
          <Button type="submit" className="w-100 mt-3" disabled={create.isPending || !name.trim() || !!tagError}>
            Create key
          </Button>
        </Form>
        {create.isError && (
          <Alert variant="danger" className="mt-2 mb-0">
            {errorText(create.error)}
          </Alert>
        )}
        {secret && (
          <Alert variant="success" className="mt-2 mb-0" dismissible onClose={() => setSecret(null)}>
            <div className="mb-2">
              Key <strong>{secret.name}</strong> created. Copy it now: it is shown only once.
            </div>
            <InputGroup>
              <Form.Control readOnly value={secret.value} className="font-monospace" onFocus={(e) => e.target.select()} />
              <Button
                variant="outline-secondary"
                onClick={() => navigator.clipboard.writeText(secret.value).then(() => setCopied(true))}
              >
                <IconCopy size={16} className="me-1" />
                {copied ? 'Copied' : 'Copy'}
              </Button>
            </InputGroup>
          </Alert>
        )}
      </Card.Body>
    </Card>
  )
}

/** A key's expiry, with a warning when near, and a small editor. */
function KeyExpiry({ k }: { k: ApiKey }) {
  const client = useQueryClient()
  const maxDays = useAuth().status?.policy.api_key_max_days ?? 0
  const [editing, setEditing] = useState(false)
  const [date, setDate] = useState('')
  const save = useMutation({
    mutationFn: (expires: number | null) => api.updateApiKey(k.id, { expires }),
    onSuccess: () => {
      setEditing(false)
      return client.invalidateQueries({ queryKey: ['apikeys'] })
    },
  })
  const state = expiryState(k.expires)
  const color = { never: undefined, ok: undefined, soon: 'var(--kx-warn)', expired: 'var(--kx-bad)' }[state]
  if (!editing)
    return (
      <div className="small">
        <span className={state === 'never' || state === 'ok' ? 'text-secondary' : 'fw-semibold'}>
          {color && <Dot color={color} />}
          {expiryText(k.expires)}
        </span>{' '}
        <Button
          variant="link"
          size="sm"
          className="p-0 align-baseline"
          onClick={() => {
            setDate(k.expires ? toDateInput(k.expires) : latestDate(maxDays) ?? '')
            setEditing(true)
          }}
        >
          Change
        </Button>
      </div>
    )
  return (
    <div className="d-flex flex-column gap-1" style={{ minWidth: 190 }}>
      <Form.Control
        size="sm"
        type="date"
        value={date}
        min={earliestDate()}
        max={latestDate(maxDays)}
        aria-label={`Expiry of ${k.name}`}
        onChange={(e) => setDate(e.target.value)}
      />
      <div className="d-flex gap-1">
        <Button size="sm" disabled={save.isPending || !fromDateInput(date)} onClick={() => save.mutate(fromDateInput(date))}>
          Save
        </Button>
        {maxDays === 0 && (
          <Button size="sm" variant="outline-secondary" disabled={save.isPending} onClick={() => save.mutate(null)}>
            Never
          </Button>
        )}
        <Button size="sm" variant="link" onClick={() => setEditing(false)}>
          Cancel
        </Button>
      </div>
      {save.isError && <div className="small text-danger">{errorText(save.error)}</div>}
    </div>
  )
}

/** Connectors that found this server and ask for a key. */
function ConnectorRequests() {
  const client = useQueryClient()
  const waiting = useQuery({ queryKey: ['connector-requests'], queryFn: api.connectorRequests, refetchInterval: 3000 })
  const refresh = () => client.invalidateQueries({ queryKey: ['connector-requests'] })
  const answer = useMutation({
    mutationFn: (a: { id: string; yes: boolean }) => (a.yes ? api.acceptConnector(a.id) : api.declineConnector(a.id)),
    // The connector collects its key within seconds: then it is in the list below.
    onSuccess: () => window.setTimeout(() => client.invalidateQueries({ queryKey: ['apikeys'] }), 4000),
    onSettled: refresh,
  })
  if (!waiting.data?.length && !answer.isError) return null
  return (
    <Card className="mb-3" role="region" aria-label="Connectors asking for access">
      <Card.Header>
        <Card.Title>
          Connectors asking for access <Help topic="connectorRequests" />
        </Card.Title>
      </Card.Header>
      <Table responsive className="card-table table-vcenter mb-0">
        <thead>
          <tr>
            <th>Connector</th>
            <th>Code</th>
            <th>May write</th>
            <th>From</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {waiting.data?.map((r) => (
            <tr key={r.id}>
              <td>
                <div className="fw-semibold">{r.name}</div>
                <div className="text-secondary small">
                  {r.kind} {r.version}
                </div>
              </td>
              <td className="font-monospace fw-semibold">{r.code}</td>
              <td>
                <span className="font-monospace">{r.metrics}</span>
                {r.events && <div className="text-secondary small">and events and alarms under that name</div>}
              </td>
              <td className="font-monospace text-secondary">{r.source}</td>
              <td className="text-end text-nowrap">
                <Button size="sm" className="me-2" disabled={answer.isPending} onClick={() => answer.mutate({ id: r.id, yes: true })}>
                  Accept
                </Button>
                <Button
                  size="sm"
                  variant="outline-secondary"
                  disabled={answer.isPending}
                  onClick={() => answer.mutate({ id: r.id, yes: false })}
                >
                  Decline
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </Table>
      <Card.Footer className="small text-secondary">
        Accept only when the connector shows the same code. It then gets an API key that may only write what is listed here.
      </Card.Footer>
      {answer.isError && (
        <Alert variant="danger" className="m-2">
          {errorText(answer.error)}
        </Alert>
      )}
    </Card>
  )
}

export function KeysPage() {
  const client = useQueryClient()
  const keys = useQuery({ queryKey: ['apikeys'], queryFn: api.apiKeys })
  const soon = keys.data?.filter((k) => expiryState(k.expires) === 'soon') ?? []
  const expired = keys.data?.filter((k) => expiryState(k.expires) === 'expired') ?? []
  const names = useQuery({ queryKey: ['metricnames'], queryFn: () => api.metricNames(), staleTime: 60_000 })
  const revoke = useMutation({
    mutationFn: api.revokeApiKey,
    onSuccess: () => client.invalidateQueries({ queryKey: ['apikeys'] }),
  })
  return (
    <AdminOnly>
      <datalist id="kx-metric-names">
        {names.data?.slice(0, 500).map((n) => (
          <option key={n} value={n} />
        ))}
      </datalist>
      <SubPageHeader title="API keys" help="securityKeys">
        For applications and collectors. Send a key as <code>Authorization: Bearer &lt;key&gt;</code> or as the
        password of HTTP Basic auth.
      </SubPageHeader>
      {(soon.length > 0 || expired.length > 0) && (
        <Alert variant={expired.length > 0 ? 'danger' : 'warning'}>
          {expired.length > 0 && (
            <div>
              Expired, refused when used: {expired.map((k) => k.name).join(', ')}. Give the clients a new key, then
              revoke these.
            </div>
          )}
          {soon.length > 0 && (
            <div>
              Expiring within 14 days: {soon.map((k) => k.name).join(', ')}. Change the date, or give the clients a
              new key in time.
            </div>
          )}
        </Alert>
      )}
      <ConnectorRequests />
      <Split side={<NewKeyForm />}>
        <Table responsive className="card-table table-vcenter mb-0">
          <thead>
            <tr>
              <th>Name</th>
              <th colSpan={2}>May</th>
              <th>Created</th>
              <th>Expiry</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {keys.data?.length === 0 && (
              <tr>
                <td colSpan={6} className="text-secondary">
                  No API keys yet.
                </td>
              </tr>
            )}
            {keys.data?.map((k) => (
              <tr key={k.id}>
                <td>
                  <div className="fw-semibold">{k.name}</div>
                  <div className="font-monospace text-secondary small">{k.id}</div>
                </td>
                <td colSpan={2}>
                  {(k.rules ?? []).map((r, i) => (
                    <div key={i} className="small">
                      <span className="fw-semibold">{permLabel(r.permission)}</span>{' '}
                      {r.pattern === '*' ? (
                        <span className="text-secondary">all metrics</span>
                      ) : (
                        <span className="font-monospace">{r.pattern}</span>
                      )}
                      {r.tags && Object.keys(r.tags).length > 0 && (
                        <span className="text-secondary">
                          {' '}
                          with <span className="font-monospace">{formatTags(r.tags)}</span>
                        </span>
                      )}
                    </div>
                  ))}
                </td>
                <td className="text-secondary">{new Date(k.created).toLocaleDateString()}</td>
                <td>
                  <KeyExpiry k={k} />
                </td>
                <td className="text-end">
                  <Button
                    size="sm"
                    variant="outline-danger"
                    disabled={revoke.isPending}
                    onClick={() => {
                      if (confirm(`Revoke the key "${k.name}"? Clients using it stop working at once.`))
                        revoke.mutate(k.id)
                    }}
                  >
                    <IconTrash size={16} className="me-1" />
                    Revoke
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

// ---------------------------------------------------------------- audit log

const ACTIONS: Record<string, string> = {
  'auth.login': 'Signed in',
  'auth.logout': 'Signed out',
  'auth.setup': 'Set the admin password',
  'auth.password': 'Changed own password',
  'auth.failed': 'Bad credentials',
  'auth.certificate': 'Signed in with a certificate',
  'certauth.update': 'Changed certificate login',
  'certauth.map': 'Mapped a certificate',
  'certauth.unmap': 'Removed a certificate mapping',
  'limits.update': 'Changed limits',
  'access.denied': 'Refused request',
  'user.create': 'Created user',
  'user.update': 'Changed user',
  'user.delete': 'Deleted user',
  'group.create': 'Created group',
  'group.update': 'Changed group',
  'group.delete': 'Deleted group',
  'acl.create': 'Added access rule',
  'acl.delete': 'Deleted access rule',
  'apikey.create': 'Created API key',
  'apikey.revoke': 'Revoked API key',
  'apikey.update': 'Changed API key',
  'connector.request': 'Connector asked for access',
  'connector.accept': 'Accepted connector',
  'connector.decline': 'Declined connector',
  'account.lock': 'Locked account',
  'account.unlock': 'Unlocked account',
  'access.cross_site': 'Refused cross-site request',
  'metric.delete': 'Deleted metric',
  'datapoints.delete': 'Deleted data points',
  'job.submit': 'Started job',
  'job.import': 'Started import',
  'job.cancel': 'Cancelled job',
  'job.delete': 'Deleted job',
  'schedule.create': 'Created schedule',
  'schedule.delete': 'Deleted schedule',
  'schedule.update': 'Paused or resumed schedule',
  'schedule.run': 'Ran schedule',
  'rollup.create': 'Created roll-up',
  'rollup.update': 'Changed roll-up',
  'rollup.delete': 'Deleted roll-up',
  'rollup.run': 'Ran roll-up',
  'query.kill': 'Stopped query',
  'config.restore': 'Restored configuration',
}

const CATEGORIES: { value: string; label: string }[] = [
  { value: '', label: 'Everything' },
  { value: 'auth.', label: 'Sign-ins and passwords' },
  { value: 'access.denied', label: 'Refused requests' },
  { value: 'user.', label: 'Users' },
  { value: 'group.', label: 'Groups' },
  { value: 'acl.', label: 'Access rules' },
  { value: 'apikey.', label: 'API keys' },
  { value: 'account.', label: 'Account locks' },
  { value: 'certauth.', label: 'Certificate login' },
  { value: 'limits.', label: 'Limits' },
  { value: 'metric.', label: 'Deleted metrics' },
  { value: 'datapoints.', label: 'Deleted data points' },
  { value: 'job.', label: 'Jobs' },
  { value: 'schedule.', label: 'Schedules' },
  { value: 'rollup.', label: 'Roll-ups' },
  { value: 'config.', label: 'Configuration restore' },
]

const PERIODS = [
  { value: 1, label: 'Last 24 hours' },
  { value: 7, label: 'Last 7 days' },
  { value: 30, label: 'Last 30 days' },
  { value: 90, label: 'Last 90 days' },
  { value: 365, label: 'Last year' },
]

const OUTCOME: Record<AuditOutcome, { label: string; color: string }> = {
  ok: { label: 'Done', color: 'var(--kx-ok)' },
  denied: { label: 'Refused', color: 'var(--kx-bad)' },
  failed: { label: 'Failed', color: 'var(--kx-warn)' },
  pending: { label: 'Result not recorded', color: 'var(--kx-warn)' },
}

const LIMIT = 2000

const showActor = (a: string) =>
  a.startsWith('user:') ? a.slice(5) : a.startsWith('api_key:') ? `key ${a.slice(8)}` : a

/** "bob" means the user bob; "admin", "anonymous" and "api_key:..." are taken as they are. */
const actorFilter = (who: string) =>
  !who ? undefined : who.includes(':') || who === 'admin' || who === 'anonymous' || who === 'system' ? who : `user:${who}`

function csv(events: AuditEvent[]) {
  const head = ['time', 'actor', 'action', 'target', 'outcome', 'detail', 'source', 'signature']
  const signed = (s?: Signature | null) =>
    s ? `${s.full_name} (${s.user}) ${s.meaning} at ${new Date(s.time).toISOString()}: ${s.reason} [change ${s.change_sha256}, seal ${s.seal}${s.intact === false ? ', ALTERED' : ''}]` : ''
  const rows = events.map((e) =>
    [new Date(e.time).toISOString(), e.actor, e.action, e.target, e.outcome, e.detail, e.source, signed(e.signature)]
      .map(csvCell)
      .join(','),
  )
  return [head.join(','), ...rows].join('\r\n')
}

/** An electronic signature on an audit event. */
function SignatureNote({ s }: { s: Signature }) {
  return (
    <div
      className="mt-1 p-1 rounded"
      style={{ border: `1px solid ${s.intact === false ? 'var(--kx-bad)' : 'var(--kx-ok)'}` }}
      title={`Change SHA-256 ${s.change_sha256}\nSeal ${s.seal}`}
    >
      <IconSignature size={14} className="me-1" />
      <strong>{s.meaning}</strong> by {s.full_name} ({s.user}), {new Date(s.time).toLocaleString()}: {s.reason}
      {s.intact === false && <span className="ms-1 text-danger fw-bold">Signature record altered</span>}
    </div>
  )
}

export function AuditPage() {
  const [days, setDays] = useState(7)
  const [action, setAction] = useState('')
  const [outcome, setOutcome] = useState<AuditOutcome | ''>('')
  const [who, setWho] = useState('')
  const actor = actorFilter(who.trim())
  const events = useQuery({
    queryKey: ['audit', days, action, outcome, actor],
    queryFn: () => api.audit({ from: Date.now() - days * 86_400_000, limit: LIMIT, action, outcome, actor }),
    refetchInterval: 30_000,
  })
  const download = () => {
    const a = document.createElement('a')
    a.href = URL.createObjectURL(new Blob([csv(events.data ?? [])], { type: 'text/csv' }))
    a.download = `kairox-audit-${new Date().toISOString().slice(0, 10)}.csv`
    a.click()
    URL.revokeObjectURL(a.href)
  }
  return (
    <AdminOnly>
      <SubPageHeader title="Audit log" help="securityAudit">
        Every change to security, data deletions, jobs, roll-ups and settings, every sign-in, and refused requests.
      </SubPageHeader>
      <Card>
        <Card.Header className="d-flex flex-wrap gap-2 align-items-center">
          <Select
            size="sm"
            style={{ width: 160 }}
            value={days}
            onChange={(e) => setDays(Number(e.target.value))}
            aria-label="Period"
          >
            {PERIODS.map((p) => (
              <option key={p.value} value={p.value}>
                {p.label}
              </option>
            ))}
          </Select>
          <Select
            size="sm"
            style={{ width: 210 }}
            value={action}
            onChange={(e) => setAction(e.target.value)}
            aria-label="What"
          >
            {CATEGORIES.map((c) => (
              <option key={c.value} value={c.value}>
                {c.label}
              </option>
            ))}
          </Select>
          <Select
            size="sm"
            style={{ width: 140 }}
            value={outcome}
            onChange={(e) => setOutcome(e.target.value as AuditOutcome | '')}
            aria-label="Result"
          >
            <option value="">Any result</option>
            <option value="ok">Done</option>
            <option value="denied">Refused</option>
            <option value="failed">Failed</option>
          </Select>
          <Form.Control
            size="sm"
            style={{ width: 170 }}
            value={who}
            onChange={(e) => setWho(e.target.value)}
            placeholder="Who (user name)"
            aria-label="Who"
          />
          <span className="text-secondary small ms-auto">
            {events.data && `${events.data.length}${events.data.length >= LIMIT ? '+' : ''} events`}
          </span>
          <Button size="sm" variant="outline-secondary" onClick={download} disabled={!events.data?.length}>
            <IconDownload size={16} className="me-1" />
            Download CSV
          </Button>
        </Card.Header>
        <Table responsive className="card-table table-vcenter mb-0 small">
          <thead>
            <tr>
              <th>Time</th>
              <th>Who</th>
              <th>What</th>
              <th>On</th>
              <th>Result</th>
              <th>Details</th>
              <th>From</th>
            </tr>
          </thead>
          <tbody>
            {events.data?.length === 0 && (
              <tr>
                <td colSpan={7} className="text-secondary">
                  Nothing recorded for this filter.
                </td>
              </tr>
            )}
            {events.isError && (
              <tr>
                <td colSpan={7} className="text-danger">
                  {errorText(events.error)}
                </td>
              </tr>
            )}
            {events.data?.map((e, i) => (
              <tr key={`${e.time}-${i}`}>
                <td className="text-nowrap kx-num">{new Date(e.time).toLocaleString()}</td>
                <td>{showActor(e.actor)}</td>
                <td title={e.action}>{ACTIONS[e.action] ?? e.action}</td>
                <td className="font-monospace">{e.target}</td>
                <td className="text-nowrap">
                  <Dot color={OUTCOME[e.outcome].color} />
                  {OUTCOME[e.outcome].label}
                </td>
                <td className="text-secondary">
                  {e.detail}
                  {e.signature && <SignatureNote s={e.signature} />}
                </td>
                <td className="text-secondary font-monospace">{e.source}</td>
              </tr>
            ))}
          </tbody>
        </Table>
      </Card>
    </AdminOnly>
  )
}

// ---------------------------------------------------------------- your account

export function AccountPage() {
  const auth = useAuth()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const change = useMutation({
    mutationFn: () => api.changePassword(current, next),
    onSuccess: () => {
      setCurrent('')
      setNext('')
    },
  })
  // The app shell shows the sign-in form until someone is signed in.
  if (!auth.status || !auth.signedIn) return null
  const p = auth.status.principal
  return (
    <>
      <SubPageHeader title="Your account">
        Signed in as <strong>{auth.userName}</strong>
        {auth.isAdmin ? ', an administrator' : ''}
        {p.kind === 'user' && p.groups.length > 0 && <> · groups: {p.groups.join(', ')}</>}.
      </SubPageHeader>
      <Card style={{ maxWidth: 520 }}>
        <Card.Header>
          <Card.Title>Change your password</Card.Title>
        </Card.Header>
        <Card.Body>
          <Form
            onSubmit={(e) => {
              e.preventDefault()
              change.mutate()
            }}
          >
            <Form.Group className="mb-2" controlId="ac-current">
              <Form.Label>Current password</Form.Label>
              <Form.Control
                type="password"
                value={current}
                onChange={(e) => setCurrent(e.target.value)}
                autoComplete="current-password"
                required
              />
            </Form.Group>
            <Form.Group className="mb-2" controlId="ac-new">
              <Form.Label>New password (12+ characters)</Form.Label>
              <Form.Control
                type="password"
                value={next}
                minLength={12}
                onChange={(e) => setNext(e.target.value)}
                autoComplete="new-password"
                required
              />
            </Form.Group>
            <Button type="submit" className="w-100 mt-2" disabled={change.isPending}>
              Change password
            </Button>
          </Form>
          {change.isSuccess && (
            <Alert variant="success" className="mt-2 mb-0">
              Password changed. Your other sessions were signed out.
            </Alert>
          )}
          {change.isError && (
            <Alert variant="danger" className="mt-2 mb-0">
              {errorText(change.error)}
            </Alert>
          )}
        </Card.Body>
      </Card>
    </>
  )
}
