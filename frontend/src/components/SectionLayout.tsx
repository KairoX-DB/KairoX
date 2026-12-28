import type { Icon } from '@tabler/icons-react'
import { Fragment, type ReactNode } from 'react'
import { NavLink, Outlet, matchPath, useLocation } from 'react-router'
import { useAuth } from '../auth.tsx'
import type { HelpTopic } from '../help/topics.tsx'
import { Help } from './Help.tsx'

export interface SectionItem {
  /** Path relative to the section, '' for the section's first page. */
  to: string
  label: string
  icon: Icon
  /** For administrators: others do not see the item, and its page says so when opened by address. */
  adminOnly?: boolean
  /** Small text under the label, e.g. a count. */
  hint?: ReactNode
  /** Heading shown above the first item of a group, e.g. 'Advanced'. */
  group?: string
}

/**
 * A section with several parts (Jobs, Rollups, Security, Settings): a glass side menu on the left and one sub-page at
 * a time on the right, so no page grows into a long scroll. Use it as a layout route; each item is a child route:
 *
 *   <Route path="jobs" element={<SectionLayout title="Jobs" base="/jobs" items={JOB_ITEMS} />}>
 *     <Route index element={<JobList />} />
 *     <Route path="export" element={<ExportForm />} />
 *   </Route>
 */
export default function SectionLayout({
  title,
  base,
  items,
  description,
}: {
  title: string
  /** The section's own path, e.g. '/jobs'. */
  base: string
  items: SectionItem[]
  description?: ReactNode
}) {
  const auth = useAuth()
  const { pathname } = useLocation()
  const here = items.find((i) => matchPath(i.to ? `${base}/${i.to}` : base, pathname))
  const refused = here?.adminOnly && !auth.isAdmin
  const visible = items.filter((i) => !i.adminOnly || auth.isAdmin)
  return (
    <div className="kx-section">
      <nav className="kx-side kx-glass" aria-label={`${title} menu`}>
        <div className="kx-side-title">{title}</div>
        {visible.map(({ to, label, icon: Icon, hint, group }, i) => (
          <Fragment key={to}>
            {group && group !== visible[i - 1]?.group && <div className="kx-side-group">{group}</div>}
            <NavLink to={to ? `${base}/${to}` : base} end={!to} className="kx-side-item">
              <Icon size={18} stroke={1.9} aria-hidden="true" />
              <span className="kx-side-label">
                {label}
                {hint && <span className="kx-side-hint">{hint}</span>}
              </span>
            </NavLink>
          </Fragment>
        ))}
        {description && <div className="kx-side-note">{description}</div>}
      </nav>
      <div className="kx-section-body">
        {refused ? auth.status && <NeedsAdmin /> : <Outlet />}
      </div>
    </div>
  )
}

/** Shown in place of a page only administrators may use. */
export function NeedsAdmin() {
  return (
    <div className="kx-glass kx-panel kx-empty">
      <div className="fw-semibold" style={{ color: 'var(--kx-text)', fontSize: 16 }}>
        This page needs an administrator
      </div>
    </div>
  )
}

/** Header for one sub-page of a section, with a "?" when it has a help topic. */
export function SubPageHeader({ title, help, children }: { title: string; help?: HelpTopic; children?: ReactNode }) {
  return (
    <div className="page-header mb-3">
      <div className="kx-help-label mb-0">
        <h2 className="page-title">{title}</h2>
        {help && <Help topic={help} />}
      </div>
      {children && <div className="text-secondary">{children}</div>}
    </div>
  )
}
