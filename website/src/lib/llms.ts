// Shared by llms.txt and llms-full.txt, the plain-text guides for AI assistants (https://llmstxt.org).
import { getCollection } from 'astro:content';

export const intro = `# KairoX Historian

> KairoX Historian (KairoX for short) is a new-generation, open-source data historian for plants, grids and fleets: a time-series database written in Rust that stores its data in Apache Cassandra 5. It runs on Linux, has a web UI and a REST API that KairosDB 1.3 clients can use, and is licensed under Apache-2.0.
`;

const sections: [folder: string, label: string][] = [
  ['docs', 'Start here'],
  ['install', 'Installation'],
  ['guides', 'Using KairoX'],
  ['connectors', 'Connectors'],
  ['api', 'REST API'],
  ['reference', 'Reference'],
  ['security', 'Security'],
  ['architecture', 'Architecture'],
  ['benchmarks', 'Benchmarks and test reports'],
  ['project', 'Project'],
];

export async function docsBySection(site: URL) {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  const docs = (await getCollection('docs')).sort((a, b) => (a.id < b.id ? -1 : 1));
  const known = new Set(sections.map(([folder]) => folder));
  const missing = docs.filter((d) => !known.has(d.id.split('/')[0]));
  if (missing.length) throw new Error(`Add a section in src/lib/llms.ts for: ${missing.map((d) => d.id).join(', ')}`);
  return sections.map(([folder, label]) => ({
    label,
    pages: docs
      .filter((d) => d.id.split('/')[0] === folder)
      .map((d) => ({
        title: d.data.title,
        description: d.data.description ?? '',
        url: new URL(`${base}/${d.id}/`, site).href,
        body: d.body ?? '',
      })),
  }));
}
