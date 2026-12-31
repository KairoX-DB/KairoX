import type { APIRoute } from 'astro';
import { docsBySection, intro } from '../lib/llms';

// MDX pages start with component imports, which mean nothing to a reader.
const clean = (body: string) => body.replace(/^import .+ from .+;?\n/gm, '').trim();

export const GET: APIRoute = async ({ site }) => {
  const pages = (await docsBySection(site!)).flatMap((s) => s.pages);
  const text = [intro, ...pages.map((p) => `# ${p.title}\n\nPage: ${p.url}\n\n${clean(p.body)}\n`)].join('\n---\n\n');
  return new Response(text, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
};
