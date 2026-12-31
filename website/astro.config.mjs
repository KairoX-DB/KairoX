// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

// Served from GitHub Pages as a project site: https://kairox-db.github.io/KairoX/
// Override with SITE_URL / BASE_PATH for a custom domain.
const site = process.env.SITE_URL ?? 'https://kairox-db.github.io';
const base = process.env.BASE_PATH ?? '/KairoX';
const ogImage = `${site}${base}/og-image.jpg`;
const ogImageAlt = 'KairoX Historian, the new-generation historian built for plants';

export default defineConfig({
  site,
  base,
  // GitHub Pages serves folder URLs with a slash; one form keeps the sitemap free of duplicates.
  trailingSlash: 'always',
  // Old URLs of pages that moved in the December 2026 menu reorganization.
  redirects: {
    '/guides/cluster': `${base}/install/cluster-setup/`,
    '/project/test-report': `${base}/benchmarks/cluster-test-report/`,
  },
  integrations: [
    starlight({
      title: 'KairoX Historian',
      description:
        'KairoX Historian is a new-generation, open-source data historian for industrial sites, written in Rust.',
      logo: { src: './src/assets/logo.svg', replacesTitle: false },
      favicon: '/favicon.svg',
      head: [
        { tag: 'script', attrs: { src: `${base}/js/lightbox.js`, defer: true } },
        // Preview picture when a page is shared (LinkedIn, Slack, X).
        { tag: 'meta', attrs: { property: 'og:image', content: ogImage } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1280' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '640' } },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: ogImageAlt } },
        { tag: 'meta', attrs: { name: 'twitter:image', content: ogImage } },
      ],
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/KairoX-DB/KairoX' }],
      editLink: { baseUrl: 'https://github.com/KairoX-DB/KairoX/edit/main/website/' },
      lastUpdated: false,
      customCss: [
        '@fontsource-variable/inter',
        '@fontsource-variable/jetbrains-mono',
        '@fontsource/space-grotesk/600.css',
        '@fontsource/space-grotesk/700.css',
        './src/styles/theme.css',
      ],
      expressiveCode: {
        themes: ['github-dark-default', 'github-light-default'],
        styleOverrides: {
          borderRadius: '14px',
          borderColor: ({ theme }) => (theme.type === 'dark' ? 'rgba(255,255,255,.16)' : 'rgba(255,255,255,.8)'),
          codeBackground: ({ theme }) => (theme.type === 'dark' ? 'rgba(15,8,45,.55)' : 'rgba(255,255,255,.8)'),
          frames: {
            editorTabBarBackground: ({ theme }) => (theme.type === 'dark' ? 'rgba(15,8,45,.65)' : 'rgba(255,255,255,.6)'),
            terminalTitlebarBackground: ({ theme }) => (theme.type === 'dark' ? 'rgba(15,8,45,.65)' : 'rgba(255,255,255,.6)'),
            terminalBackground: ({ theme }) => (theme.type === 'dark' ? 'rgba(15,8,45,.55)' : 'rgba(255,255,255,.8)'),
            frameBoxShadowCssValue: '0 18px 50px rgba(20,10,60,.25)',
          },
        },
      },
      sidebar: [
        {
          label: 'Start here',
          items: [
            { label: 'Introduction', slug: 'docs/introduction' },
            { label: 'Quick start', slug: 'docs/quick-start' },
            { label: 'Coming from KairosDB', slug: 'docs/kairosdb-compatibility' },
            { label: 'Downloads', slug: 'project/downloads' },
          ],
        },
        {
          label: 'Installation',
          items: [
            {
              label: 'Single server',
              items: [
                { label: 'Overview', slug: 'install' },
                { label: 'One-step install', slug: 'install/one-step' },
                { label: 'Linux without Docker', slug: 'install/linux' },
                { label: 'Docker', slug: 'install/docker' },
                { label: 'systemd service', slug: 'install/systemd' },
                { label: 'Kubernetes (Helm)', slug: 'install/kubernetes' },
                { label: 'Cassandra setup', slug: 'install/cassandra' },
                { label: 'Build from source', slug: 'install/from-source' },
              ],
            },
            {
              label: 'Cluster',
              items: [
                { label: 'Set up a cluster (web UI)', slug: 'install/cluster-setup' },
                { label: 'Run a cluster (config file)', slug: 'install/cluster' },
                { label: 'Scale to N nodes', slug: 'install/scale' },
              ],
            },
          ],
        },
        {
          label: 'Using KairoX',
          items: [
            { label: 'Query Explorer', slug: 'guides/query-explorer' },
            { label: 'Per series and across series', slug: 'guides/across-series' },
            { label: 'Data types and type locks', slug: 'guides/data-types' },
            { label: 'Compression', slug: 'guides/compression' },
            { label: 'Beast mode', slug: 'guides/beast-mode' },
            { label: 'Roll-ups', slug: 'guides/rollups' },
            { label: 'Assets and bound series', slug: 'guides/assets' },
            { label: 'Historian features', slug: 'guides/historian' },
            { label: 'Events', slug: 'guides/events' },
            { label: 'Alarms', slug: 'guides/alarms' },
          ],
        },
        {
          label: 'Connectors',
          items: [
            { label: 'Overview', slug: 'connectors' },
            { label: 'Grafana', slug: 'connectors/grafana' },
            { label: 'OPC UA', slug: 'connectors/opc-ua' },
            { label: 'AI assistants (MCP)', slug: 'connectors/ai-assistants' },
          ],
        },
        {
          label: 'Security',
          items: [
            { label: 'Security model', slug: 'security/overview' },
            { label: 'Lost admin password', slug: 'security/lost-password' },
            { label: 'API keys', slug: 'security/api-keys' },
            { label: 'Users, groups and metric access', slug: 'security/acl' },
            { label: 'Audit log', slug: 'security/audit' },
            { label: 'Electronic signatures', slug: 'security/signatures' },
            { label: 'TLS', slug: 'security/tls' },
            { label: 'Hardening', slug: 'security/hardening' },
            { label: 'Audit reports', slug: 'security/audits' },
            { label: 'App pages, December 2026', slug: 'security/audits/2026-12-28-app-pages' },
          ],
        },
        {
          label: 'API',
          items: [
            { label: 'REST overview', slug: 'api/overview' },
            { label: 'Writing data', slug: 'api/write' },
            { label: 'Querying data', slug: 'api/query' },
            { label: 'Metadata and deletes', slug: 'api/metadata' },
            { label: 'Auth and API key endpoints', slug: 'api/auth' },
            { label: 'Monitoring', slug: 'api/monitoring' },
            { label: 'Annotations', slug: 'api/annotations' },
            { label: 'Rollups', slug: 'api/rollups' },
            { label: 'Export, import and backup', slug: 'api/jobs' },
          ],
        },
        {
          label: 'Reference',
          items: [
            {
              label: 'Aggregators',
              items: [
                { label: 'Overview', slug: 'reference/aggregators' },
                { label: 'Range aggregators', slug: 'reference/aggregators/range' },
                { label: 'Point aggregators', slug: 'reference/aggregators/point' },
                { label: 'gaps and save_as', slug: 'reference/aggregators/special' },
                { label: 'Historian aggregates', slug: 'reference/aggregators/historian' },
              ],
            },
            { label: 'Configuration', slug: 'reference/configuration' },
            { label: 'Environment variables', slug: 'reference/environment' },
          ],
        },
        {
          label: 'Architecture',
          items: [
            { label: 'Architecture', slug: 'architecture/overview' },
            { label: 'Write-ahead log', slug: 'architecture/wal' },
            { label: 'Storage', slug: 'architecture/storage' },
            { label: 'Scaling design', slug: 'architecture/scaling' },
            { label: 'Kafka tier', slug: 'architecture/kafka' },
            { label: 'Design decisions', slug: 'architecture/decisions' },
          ],
        },
        {
          label: 'Project',
          items: [
            { label: 'Roadmap', slug: 'project/roadmap' },
            { label: 'Feature status', slug: 'project/features' },
            { label: 'Releases and versioning', slug: 'project/releases' },
            { label: 'Contributing', slug: 'project/contributing' },
          ],
        },
      ],
    }),
  ],
});
