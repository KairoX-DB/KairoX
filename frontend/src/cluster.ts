// Words and figures shared by the Cluster pages and the Overview.

/** Role names in the words the Add a server stepper uses. */
export const ROLE_PLAIN: Record<string, string> = {
  all: 'Full',
  ingest: 'Write-only',
  query: 'Read-only',
  coordinator: 'Coordinator',
}

export const rate = (n: number) =>
  n >= 1e6 ? `${(n / 1e6).toFixed(1)} M/s` : n >= 1e3 ? `${(n / 1e3).toFixed(1)} k/s` : `${n.toFixed(n < 10 ? 1 : 0)}/s`

/** `ms`: milliseconds since the server last heard from the node. */
export function ago(ms: number) {
  const s = Math.max(0, Math.round(ms / 1000))
  if (s < 2) return 'now'
  if (s < 120) return `${s} s ago`
  if (s < 7200) return `${Math.round(s / 60)} min ago`
  return `${Math.round(s / 3600)} h ago`
}
