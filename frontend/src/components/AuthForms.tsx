import { IconArrowRight, IconKey, IconLock, IconUser } from '@tabler/icons-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'
import { api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import Logo from './Logo.tsx'

const MIN_PASSWORD = 12

/** The full-screen sign-in backdrop: animated orbs, a wave line, the pitch on the left. */
function AuthScreen({ children }: { children: ReactNode }) {
  const version = useQuery({ queryKey: ['version'], queryFn: api.version })
  return (
    <div className="kx-auth">
      <div aria-hidden="true" className="kx-auth-orb a" />
      <div aria-hidden="true" className="kx-auth-orb b" />
      <div aria-hidden="true" className="kx-auth-orb c" />
      <svg aria-hidden="true" className="kx-auth-wave" viewBox="0 0 1440 300" preserveAspectRatio="none">
        <defs>
          <linearGradient id="kxWave" x1="0" x2="1">
            <stop offset="0" stopColor="#FF5C8A" />
            <stop offset="1" stopColor="#FFB054" />
          </linearGradient>
        </defs>
        <path
          className="draw"
          d="M0 210 C 120 200 160 120 260 140 S 420 240 520 190 S 680 60 800 110 S 980 250 1080 180 S 1260 80 1440 120"
          fill="none"
          stroke="url(#kxWave)"
          strokeWidth="3"
        />
        <path
          d="M0 240 C 140 230 200 190 300 200 S 460 260 560 230 S 720 150 840 170 S 1000 260 1120 220 S 1300 160 1440 180"
          fill="none"
          stroke="rgba(255,255,255,.35)"
          strokeWidth="1.5"
        />
      </svg>
      <div className="kx-auth-row">
        <div className="kx-auth-hero">
          <div className="d-flex align-items-center gap-3">
            <Logo size={44} />
            <span className="kx-display fw-bold" style={{ fontSize: 26, letterSpacing: '-.5px' }}>
              KairoX
            </span>
          </div>
          <h1 className="kx-auth-h1">
            Every reading.
            <br />
            Every second.
            <br />
            <span className="kx-gradient-text">Always ready.</span>
          </h1>
          <p className="kx-auth-lead">The industrial time series historian for plant and IT data. Fast to store, simple to run.</p>
          <div className="d-flex gap-2 flex-wrap">
            <span className="kx-auth-chip">Built in Rust</span>
            <span className="kx-auth-chip">KairosDB API compatible</span>
            <span className="kx-auth-chip">Cassandra storage</span>
          </div>
        </div>
        {children}
      </div>
      <p className="kx-auth-foot">{version.data?.version ?? 'KairoX'} · Local accounts</p>
    </div>
  )
}

function Field({
  id,
  label,
  icon,
  children,
  extra,
}: {
  id: string
  label: string
  icon: ReactNode
  children: ReactNode
  extra?: ReactNode
}) {
  return (
    <div className="d-flex flex-column gap-2">
      <div className="d-flex justify-content-between align-items-baseline">
        <label htmlFor={id} className="fw-semibold" style={{ fontSize: 13 }}>
          {label}
        </label>
        {extra}
      </div>
      <div className="kx-auth-field">
        <span className="kx-auth-icon">{icon}</span>
        {children}
      </div>
    </div>
  )
}

function StorageLine() {
  const health = useQuery({ queryKey: ['health-status'], queryFn: api.healthStatus, retry: false })
  const ok = health.data?.every((l) => l.includes(': OK'))
  const store = health.data?.find((l) => l.startsWith('Datastore'))?.match(/\(([^,)]+)/)?.[1]
  return (
    <div className="kx-auth-status">
      <span className="kx-dot" style={{ background: health.isError ? 'var(--kx-bad)' : ok ? 'var(--kx-ok)' : 'var(--kx-warn)' }} />
      <span>
        {health.isLoading
          ? 'Checking the server…'
          : health.isError
            ? 'Cannot reach the server'
            : ok
              ? `Server online${store ? ` · ${store}` : ''}`
              : 'Server online · storage needs attention'}
      </span>
    </div>
  )
}

/** On a server of a cluster: whose password it takes. A server that joined no longer knows its old users. */
function ClusterLine() {
  const about = useQuery({
    queryKey: ['cluster-about'],
    queryFn: api.clusterAbout,
    retry: false,
    // Just after a restart it has not heard from the others yet.
    refetchInterval: (q) => (q.state.data && q.state.data.server_count < 2 ? 3000 : false),
  })
  const a = about.data
  const others = a?.servers.map((s) => s.name).filter((n) => n !== a.server) ?? []
  if (!a || others.length === 0) return null
  const named = others.slice(0, 3).join(', ') + (others.length > 3 ? ' and the others' : '')
  return (
    <div className="kx-auth-banner" role="note">
      This server is part of the cluster <strong>{a.cluster}</strong>. Use the same username and password as on{' '}
      <strong>{named}</strong>.
    </div>
  )
}

/** Sign in as admin or a local user. Every page needs a sign-in, so this stands in for the page asked for until then. */
export function LoginScreen() {
  const { refresh, status } = useAuth()
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [show, setShow] = useState(false)
  const [agreed, setAgreed] = useState(false)
  // The system use notice (Settings, Security, Sign-in notice).
  const banner = status?.login_banner ?? ''
  const mustAccept = !!banner && !!status?.login_banner_must_accept
  const login = useMutation({
    mutationFn: () => api.login(password, username.trim(), mustAccept && agreed),
    // The page asked for shows once the session is known (see Layout).
    onSuccess: () => refresh(),
  })
  return (
    <AuthScreen>
      <form
        className="kx-auth-card"
        onSubmit={(e) => {
          e.preventDefault()
          login.mutate()
        }}
      >
        <div className="d-flex flex-column gap-1">
          <h2 className="m-0 kx-display" style={{ fontSize: 28, fontWeight: 600, letterSpacing: '-.4px' }}>
            Welcome back
          </h2>
          <p className="m-0 text-secondary">Sign in to your KairoX server</p>
        </div>
        <ClusterLine />
        {banner && (
          <div className="kx-auth-banner" role="note" aria-label="System use notice">
            {banner}
          </div>
        )}
        <Field id="kx-user" label="Username" icon={<IconUser size={18} />}>
          <input
            id="kx-user"
            className="kx-auth-input"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            autoComplete="username"
            placeholder="admin or your user name"
            autoFocus
            required
          />
        </Field>
        <Field id="kx-pass" label="Password" icon={<IconLock size={18} />}>
          <input
            id="kx-pass"
            className="kx-auth-input"
            style={{ paddingRight: 72 }}
            type={show ? 'text' : 'password'}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="Your password"
            autoComplete="current-password"
            required
          />
          <button type="button" className="kx-auth-show" onClick={() => setShow((v) => !v)}>
            {show ? 'Hide' : 'Show'}
          </button>
        </Field>
        {mustAccept && (
          <label className="kx-auth-agree">
            <input type="checkbox" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} required />
            <span>I have read and agree to the notice above</span>
          </label>
        )}
        {login.isError && (
          <div className="kx-auth-error" role="alert">
            {login.error.message.toLowerCase().includes('locked')
              ? 'This account is locked after too many failed sign-ins. ' +
                (login.error.message.match(/try again in \d+ minutes?/)?.[0]?.replace(/^t/, 'T') ?? 'Try again later') +
                ', or ask an administrator to unlock it.'
              : login.error.message.includes('401') || login.error.message.toLowerCase().includes('invalid')
                ? 'Wrong username or password.'
                : login.error.message}
          </div>
        )}
        <button
          type="submit"
          className="kx-primary kx-auth-submit"
          disabled={login.isPending || (mustAccept && !agreed)}
        >
          {login.isPending ? 'Signing in…' : 'Sign in'}
          <IconArrowRight size={18} stroke={2.4} />
        </button>
        <StorageLine />
      </form>
    </AuthScreen>
  )
}

/** First start: exchange the setup token from the server log for the admin password. */
export function SetupScreen() {
  const { refresh } = useAuth()
  const [token, setToken] = useState('')
  const [password, setPassword] = useState('')
  const [confirm, setConfirm] = useState('')
  const setup = useMutation({
    mutationFn: async () => {
      await api.setup(token.trim(), password)
      await api.login(password)
    },
    onSuccess: refresh,
  })
  const mismatch = confirm.length > 0 && confirm !== password
  return (
    <AuthScreen>
      <form
        className="kx-auth-card"
        onSubmit={(e) => {
          e.preventDefault()
          setup.mutate()
        }}
      >
        <div className="d-flex flex-column gap-1">
          <h2 className="m-0 kx-display" style={{ fontSize: 28, fontWeight: 600, letterSpacing: '-.4px' }}>
            Set the admin password
          </h2>
          <p className="m-0 text-secondary" style={{ fontSize: 13.5 }}>
            Copy the setup token from the server log (the line with <code>setup_token=</code>) and choose a password of
            at least {MIN_PASSWORD} characters.
          </p>
        </div>
        <Field id="kx-token" label="Setup token" icon={<IconKey size={18} />}>
          <input
            id="kx-token"
            className="kx-auth-input"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            autoComplete="off"
            required
          />
        </Field>
        <Field id="kx-new" label="Admin password" icon={<IconLock size={18} />}>
          <input
            id="kx-new"
            className="kx-auth-input"
            type="password"
            minLength={MIN_PASSWORD}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete="new-password"
            required
          />
        </Field>
        <Field id="kx-repeat" label="Repeat password" icon={<IconLock size={18} />}>
          <input
            id="kx-repeat"
            className="kx-auth-input"
            type="password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            autoComplete="new-password"
            aria-invalid={mismatch}
            required
          />
        </Field>
        {mismatch && <div className="kx-auth-error">The passwords differ.</div>}
        {setup.isError && (
          <div className="kx-auth-error" role="alert">
            {setup.error.message}
          </div>
        )}
        <button
          type="submit"
          className="kx-primary kx-auth-submit"
          disabled={setup.isPending || mismatch || password.length < MIN_PASSWORD}
        >
          {setup.isPending ? 'Saving…' : 'Set password and sign in'}
          <IconArrowRight size={18} stroke={2.4} />
        </button>
        <StorageLine />
      </form>
    </AuthScreen>
  )
}
