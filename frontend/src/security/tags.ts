// Tag conditions of access rules, typed as text: `site=plant1|plant2, line=a`.
// Tags are separated by commas, values of one tag by `|`; a series must carry
// one of the values of every tag listed.

export type TagConditions = Record<string, string[]>

/** Parse `site=plant1|plant2, line=a`; empty text means no conditions. */
export function parseTags(text: string): { tags: TagConditions; error?: string } {
  const tags: TagConditions = {}
  for (const part of text.split(',')) {
    const p = part.trim()
    if (!p) continue
    const eq = p.indexOf('=')
    if (eq <= 0) return { tags, error: `"${p}" needs the form tag=value` }
    const key = p.slice(0, eq).trim()
    const values = p
      .slice(eq + 1)
      .split('|')
      .map((v) => v.trim())
      .filter(Boolean)
    if (!values.length) return { tags, error: `give at least one value for tag "${key}"` }
    if (tags[key]) return { tags, error: `tag "${key}" is listed twice` }
    tags[key] = [...new Set(values)]
  }
  return { tags }
}

/** `site=plant1|plant2, line=a`, or '' for none. */
export function formatTags(tags?: TagConditions | null): string {
  if (!tags) return ''
  return Object.entries(tags)
    .map(([k, v]) => `${k}=${v.join('|')}`)
    .join(', ')
}

/** The tags of one series, typed as `site=plant1, line=a` (one value each). */
export function parseSeries(text: string): { tags: Record<string, string>; error?: string } {
  const { tags, error } = parseTags(text)
  if (error) return { tags: {}, error }
  const one: Record<string, string> = {}
  for (const [k, v] of Object.entries(tags)) {
    if (v.length !== 1) return { tags: {}, error: `a series has one value per tag; "${k}" has ${v.length}` }
    one[k] = v[0]
  }
  return { tags: one }
}
