import type { ReactNode } from 'react'
import { Route, Routes } from 'react-router'
import {
  IconAdjustments,
  IconAdjustmentsHorizontal,
  IconBinaryTree2,
  IconCalendarRepeat,
  IconGridDots,
  IconLayoutDashboard,
  IconServer2,
  IconFlask,
  IconLink,
  IconStairs,
  IconDatabase,
  IconDatabaseExport,
  IconDatabaseImport,
  IconFileText,
  IconFileZip,
  IconCertificate,
  IconGauge,
  IconKey,
  IconLock,
  IconShield,
  IconUser,
  IconUsers,
  IconUsersGroup,
  IconListCheck,
  IconPlus,
  IconShieldCheck,
  IconStack2,
  IconTransferIn,
  IconRefresh,
  IconPuzzle,
  IconBell,
  IconTimelineEvent,
} from '@tabler/icons-react'
import Layout from './components/Layout.tsx'
import { AssetTreePage, BindingsPage, CompressionPage, LevelsPage, PreviewPage } from './pages/Assets.tsx'
import SectionLayout, { type SectionItem } from './components/SectionLayout.tsx'
import { AddServerPage, JoinClusterPage } from './pages/ClusterJoin.tsx'
import { ClusterNodes, ClusterOverview, ClusterSettings, ClusterShards, ClusterStorage, ClusterSync } from './pages/Cluster.tsx'
import { BackupPage, ExportPage, ImportPage, JobsPage, KairosDbPage, PackPage, SchedulesPage, SnapshotsPage } from './pages/Jobs.tsx'
import { AlarmsPage } from './pages/Alarms.tsx'
import { EventsAddonPage, EventsPage, EventStreamsPage } from './pages/Events.tsx'
import Monitor from './pages/Monitor.tsx'
import NotFound from './pages/NotFound.tsx'
import Overview from './pages/Overview.tsx'
import QueryExplorer from './pages/QueryExplorer.tsx'
import { NewRollupPage, RollupsPage } from './pages/Rollups.tsx'
import {
  AccountPage,
  AuditPage,
  GroupsPage,
  KeysPage,
  RulesPage,
  SecurityOverview,
  UsersPage,
} from './pages/Security.tsx'
import CertificatesPage from './pages/SecurityCertificates.tsx'
import LimitsPage from './pages/SecurityLimits.tsx'
import TypeLocksPage from './pages/TypeLocks.tsx'
import SettingsSection, { SettingsGroup, SettingsIndex } from './pages/Settings.tsx'

/** Pages that are lists and forms scroll inside the main area; the window itself never scrolls. */
const JOBS: SectionItem[] = [
  { to: '', label: 'Jobs', icon: IconListCheck },
  { to: 'export', label: 'Export data', icon: IconDatabaseExport },
  { to: 'import', label: 'Import data', icon: IconDatabaseImport },
  { to: 'kairosdb', label: 'Import from KairosDB', icon: IconTransferIn, adminOnly: true },
  { to: 'schedules', label: 'Schedules', icon: IconCalendarRepeat, adminOnly: true },
  { to: 'backup', label: 'Backup and restore', icon: IconShieldCheck, adminOnly: true },
  { to: 'snapshots', label: 'Database snapshots', icon: IconDatabase, adminOnly: true },
  { to: 'pack', label: 'Compress history', icon: IconFileZip, adminOnly: true },
]

const ROLLUPS: SectionItem[] = [
  { to: '', label: 'Roll-up tasks', icon: IconStack2 },
  { to: 'new', label: 'New roll-up', icon: IconPlus, adminOnly: true },
]

const ASSETS: SectionItem[] = [
  { to: '', label: 'Asset tree', icon: IconBinaryTree2 },
  { to: 'bindings', label: 'Bound series', icon: IconLink },
  { to: 'compression', label: 'Compression', icon: IconAdjustmentsHorizontal },
  { to: 'preview', label: 'Try a rule', icon: IconFlask },
  { to: 'types', label: 'Type locks', icon: IconLock },
  { to: 'levels', label: 'ISA-95 levels', icon: IconStairs },
]

const EVENTS: SectionItem[] = [
  { to: '', label: 'Events', icon: IconTimelineEvent },
  { to: 'alarms', label: 'Alarms', icon: IconBell },
  { to: 'streams', label: 'Streams', icon: IconStack2 },
  { to: 'addon', label: 'Add-on', icon: IconPuzzle, adminOnly: true },
]

const SECURITY: SectionItem[] = [
  { to: '', label: 'Overview', icon: IconShield },
  { to: 'users', label: 'Users', icon: IconUsers, adminOnly: true },
  { to: 'groups', label: 'Groups', icon: IconUsersGroup, adminOnly: true },
  { to: 'rules', label: 'Metric access', icon: IconLock, adminOnly: true },
  { to: 'keys', label: 'API keys', icon: IconKey, adminOnly: true },
  { to: 'certificates', label: 'Certificates', icon: IconCertificate, adminOnly: true },
  { to: 'limits', label: 'Limits', icon: IconGauge, adminOnly: true },
  { to: 'audit', label: 'Audit log', icon: IconFileText, adminOnly: true },
  { to: 'account', label: 'Your account', icon: IconUser },
]

const CLUSTER: SectionItem[] = [
  { to: '', label: 'Overview', icon: IconLayoutDashboard },
  { to: 'nodes', label: 'Servers', icon: IconServer2 },
  { to: 'sync', label: 'Sync', icon: IconRefresh },
  { to: 'add', label: 'Add a server', icon: IconPlus, adminOnly: true },
  { to: 'shards', label: 'Shards', icon: IconGridDots, group: 'Advanced' },
  { to: 'storage', label: 'Storage', icon: IconDatabase, group: 'Advanced' },
  { to: 'settings', label: 'Settings', icon: IconAdjustments, group: 'Advanced', adminOnly: true },
]

const Scroll = ({ children }: { children: ReactNode }) => <div className="kx-page-scroll">{children}</div>

export default function App() {
  return (
    <Routes>
      <Route element={<Layout />}>
        <Route index element={<Overview />} />
        <Route path="query" element={<QueryExplorer />} />
        <Route path="rollups" element={<SectionLayout title="Rollups" base="/rollups" items={ROLLUPS} />}>
          <Route index element={<RollupsPage />} />
          <Route path="new" element={<NewRollupPage />} />
        </Route>
        <Route path="assets" element={<SectionLayout title="Assets" base="/assets" items={ASSETS} />}>
          <Route index element={<AssetTreePage />} />
          <Route path="bindings" element={<BindingsPage />} />
          <Route path="compression" element={<CompressionPage />} />
          <Route path="preview" element={<PreviewPage />} />
          <Route path="types" element={<TypeLocksPage />} />
          <Route path="levels" element={<LevelsPage />} />
        </Route>
        <Route path="jobs" element={<SectionLayout title="Jobs" base="/jobs" items={JOBS} />}>
          <Route index element={<JobsPage />} />
          <Route path="export" element={<ExportPage />} />
          <Route path="import" element={<ImportPage />} />
          <Route path="kairosdb" element={<KairosDbPage />} />
          <Route path="schedules" element={<SchedulesPage />} />
          <Route path="backup" element={<BackupPage />} />
          <Route path="snapshots" element={<SnapshotsPage />} />
          <Route path="pack" element={<PackPage />} />
        </Route>
        <Route path="cluster" element={<SectionLayout title="Cluster" base="/cluster" items={CLUSTER} />}>
          <Route index element={<ClusterOverview />} />
          <Route path="nodes" element={<ClusterNodes />} />
          <Route path="shards" element={<ClusterShards />} />
          <Route path="storage" element={<ClusterStorage />} />
          <Route path="sync" element={<ClusterSync />} />
          <Route path="settings" element={<ClusterSettings />} />
          <Route path="add" element={<AddServerPage />} />
          <Route path="join" element={<JoinClusterPage />} />
        </Route>
        <Route path="monitor" element={<Scroll><Monitor /></Scroll>} />
        <Route path="events" element={<SectionLayout title="Events and alarms" base="/events" items={EVENTS} />}>
          <Route index element={<EventsPage />} />
          <Route path="alarms" element={<AlarmsPage />} />
          <Route path="streams" element={<EventStreamsPage />} />
          <Route path="addon" element={<EventsAddonPage />} />
        </Route>
        <Route path="security" element={<SectionLayout title="Security" base="/security" items={SECURITY} />}>
          <Route index element={<SecurityOverview />} />
          <Route path="users" element={<UsersPage />} />
          <Route path="groups" element={<GroupsPage />} />
          <Route path="rules" element={<RulesPage />} />
          <Route path="keys" element={<KeysPage />} />
          <Route path="certificates" element={<CertificatesPage />} />
          <Route path="limits" element={<LimitsPage />} />
          <Route path="audit" element={<AuditPage />} />
          <Route path="account" element={<AccountPage />} />
        </Route>
        <Route path="settings" element={<SettingsSection />}>
          <Route index element={<SettingsIndex />} />
          <Route path=":group" element={<SettingsGroup />} />
        </Route>
        <Route path="login" element={null} />
        <Route path="*" element={<Scroll><NotFound /></Scroll>} />
      </Route>
    </Routes>
  )
}
