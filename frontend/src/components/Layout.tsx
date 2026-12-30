import {
  IconActivityHeartbeat,
  IconBuildingFactory2,
  IconChartLine,
  IconLayoutDashboard,
  IconListCheck,
  IconLogout,
  IconMoon,
  IconServer2,
  IconSettings,
  IconShieldLock,
  IconStack2,
  IconSun,
  IconTimelineEvent,
} from '@tabler/icons-react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, Navigate, NavLink, Outlet, useLocation, useNavigate } from 'react-router'
import { api } from '../api/client.ts'
import { useAuth } from '../auth.tsx'
import { useTheme } from '../theme.ts'
import { LoginScreen, SetupScreen } from './AuthForms.tsx'
import Logo from './Logo.tsx'
import SignatureDialog from './SignatureDialog.tsx'

const NAV = [
  { to: '/', label: 'Overview', icon: IconLayoutDashboard, end: true },
  { to: '/query', label: 'Query', icon: IconChartLine },
  { to: '/events', label: 'Events', icon: IconTimelineEvent },
  { to: '/assets', label: 'Assets', icon: IconBuildingFactory2 },
  { to: '/rollups', label: 'Rollups', icon: IconStack2 },
  { to: '/jobs', label: 'Jobs', icon: IconListCheck },
  { to: '/cluster', label: 'Cluster', icon: IconServer2 },
  { to: '/monitor', label: 'Monitor', icon: IconActivityHeartbeat },
  { to: '/security', label: 'Security', icon: IconShieldLock },
  { to: '/settings', label: 'Settings', icon: IconSettings },
]

/** The app shell: a glass top bar over the page, which fills the rest of the window. */
export default function Layout() {
  const [theme, toggleTheme] = useTheme()
  const version = useQuery({ queryKey: ['version'], queryFn: api.version })
  const auth = useAuth()
  const location = useLocation()
  const client = useQueryClient()
  const navigate = useNavigate()
  // Unresolved alerts, for the badge on Monitor.
  const signedIn = !auth.loading && !!auth.status && !auth.needsLogin && !auth.status.setup_required
  const alerts = useQuery({
    queryKey: ['alerts', 'active'],
    queryFn: () => api.alerts('active'),
    refetchInterval: 30_000,
    enabled: signedIn,
  })
  const firing = alerts.data?.firing ?? 0
  const acked = alerts.data?.acknowledged ?? 0
  // Signing out lands on the sign-in page, with nothing of the old session
  // left in the cache; signing in again goes to the overview.
  const logout = useMutation({
    mutationFn: api.logout,
    onSettled: async () => {
      await navigate('/login', { replace: true })
      await client.resetQueries()
    },
  })

  // Nothing renders before the session is known, and every page but the
  // sign-in form needs one, in every access mode.
  if (auth.loading) return <div className="kx-auth" />
  if (auth.status?.setup_required) return <SetupScreen />
  if (!auth.status || auth.needsLogin) return <LoginScreen />
  if (location.pathname === '/login') return <Navigate to="/" replace />

  return (
    <div className="kx-shell">
      <div aria-hidden="true" className="kx-orb kx-orb-a" />
      <div aria-hidden="true" className="kx-orb kx-orb-b" />
      <nav className="kx-top kx-glass" aria-label="Main menu">
        <Link to="/" className="kx-brand" aria-label="KairoX Historian home" title={version.data?.version}>
          <Logo />
          KairoX
        </Link>
        <div className="kx-navrow">
          {NAV.map(({ to, label, icon: Icon, end }) => (
            <NavLink key={to} to={to} end={end} className="kx-nav">
              <Icon size={18} stroke={1.9} aria-hidden="true" />
              {label}
              {to === '/monitor' && firing + acked > 0 && (
                <span
                  className={`kx-nav-badge${firing > 0 ? '' : ' quiet'}`}
                  title={`${firing} firing, ${acked} acknowledged`}
                  aria-label={`${firing} alerts firing, ${acked} acknowledged`}
                >
                  {firing > 0 ? firing : acked}
                </span>
              )}
            </NavLink>
          ))}
        </div>
        <div className="kx-top-end">
          <button
            type="button"
            className="kx-icon-btn"
            onClick={toggleTheme}
            aria-label={theme === 'dark' ? 'Switch to light mode' : 'Switch to dark mode'}
            title={theme === 'dark' ? 'Light mode' : 'Dark mode'}
          >
            {theme === 'dark' ? <IconSun size={18} /> : <IconMoon size={18} />}
          </button>
          <span aria-hidden="true" className="kx-vsep" />
          <Link
            to="/security/account"
            className="kx-avatar text-decoration-none"
            title={`${auth.userName} · ${auth.isAdmin ? 'Administrator' : 'User'} · your account`}
            aria-label="Your account"
          >
            {(auth.userName ?? '?').charAt(0).toUpperCase()}
          </Link>
          <button
            type="button"
            className="kx-icon-btn plain"
            onClick={() => logout.mutate()}
            aria-label="Sign out"
            title="Sign out"
          >
            <IconLogout size={18} />
          </button>
        </div>
      </nav>
      <main className="kx-main">
        <Outlet />
      </main>
      <SignatureDialog />
    </div>
  )
}
