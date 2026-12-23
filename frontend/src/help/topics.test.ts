import { describe, expect, it } from 'vitest'
import { docsUrl } from './docsUrl.ts'
import { HELP } from './topics.tsx'

/** The docs pages by path: 'guides/rollups/' and its text. */
const pages = new Map(
  Object.entries(
    import.meta.glob<string>('../../../website/src/content/docs/**/*.{md,mdx}', {
      query: '?raw',
      import: 'default',
      eager: true,
    }),
  ).map(([file, text]) => [file.replace(/^.*\/content\/docs\//, '').replace(/(\/index)?\.mdx?$/, '/'), text]),
)

/** Heading ids as the docs site makes them. */
const slug = (heading: string) =>
  heading
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .trim()
    .replace(/\s/g, '-')

describe('help topics', () => {
  it.each(Object.entries(HELP))('%s links to a page and heading that exist', (_, topic) => {
    const [page, anchor] = topic.doc.split('#')
    expect(page).toMatch(/\/$/)
    expect([...pages.keys()]).toContain(page)
    if (anchor) {
      const headings = [...pages.get(page)!.matchAll(/^#{2,4} (.+)$/gm)].map((m) => slug(m[1]))
      expect(headings).toContain(anchor)
    }
  })

  it('builds addresses on the public docs site', () => {
    expect(docsUrl('guides/rollups/')).toBe('https://kairox-db.github.io/KairoX/guides/rollups/')
  })
})
