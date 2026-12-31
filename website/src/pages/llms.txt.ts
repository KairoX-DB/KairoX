import type { APIRoute } from 'astro';
import { docsBySection, intro } from '../lib/llms';

export const GET: APIRoute = async ({ site }) => {
  const full = new URL(`${import.meta.env.BASE_URL.replace(/\/$/, '')}/llms-full.txt`, site).href;
  const sections = (await docsBySection(site!)).map(
    ({ label, pages }) => `## ${label}\n\n${pages.map((p) => `- [${p.title}](${p.url}): ${p.description}`).join('\n')}\n`,
  );
  const text = [
    intro,
    `All pages in one file: ${full}\n\nSource code: https://github.com/KairoX-DB/KairoX\n`,
    ...sections,
  ].join('\n');
  return new Response(text, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
};
