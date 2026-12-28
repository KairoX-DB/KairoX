import { afterEach, describe, expect, it, vi } from 'vitest'
import { api, ApiError, serverQueryMs } from './client.ts'

afterEach(() => vi.unstubAllGlobals())

describe('api client', () => {
  it('unwraps metric names', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ results: ['cpu'] }), { status: 200 })))
    await expect(api.metricNames()).resolves.toEqual(['cpu'])
  })

  it('reads the query time from Server-Timing', async () => {
    expect(serverQueryMs('query;dur=412.7')).toBe(412.7)
    expect(serverQueryMs('proxy;dur=3, query;dur=12')).toBe(12)
    expect(serverQueryMs(null)).toBeUndefined()
    const headers = { 'Server-Timing': 'query;dur=5.5' }
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ queries: [] }), { headers })))
    await expect(api.query({ metrics: [] })).resolves.toEqual({ queries: [], queryMs: 5.5 })
  })

  it('turns KairosDB error bodies into ApiError', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ errors: ['bad query'] }), { status: 400 })),
    )
    const err = await api.query({ metrics: [] }).catch((e: unknown) => e)
    expect(err).toBeInstanceOf(ApiError)
    expect((err as ApiError).status).toBe(400)
    expect((err as ApiError).errors).toEqual(['bad query'])
  })

  it('merges tag values from query/tags', async () => {
    const body = {
      queries: [
        {
          sample_size: 0,
          results: [
            { name: 'cpu', tags: { host: ['b', 'a'], dc: ['x'] }, values: [] },
            { name: 'cpu', tags: { host: ['a', 'c'] }, values: [] },
          ],
        },
      ],
    }
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(body), { status: 200 })))
    await expect(api.queryTags({ metrics: [{ name: 'cpu' }] })).resolves.toEqual({
      host: ['a', 'b', 'c'],
      dc: ['x'],
    })
  })

  it('returns undefined for 204', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(null, { status: 204 })))
    await expect(api.logout()).resolves.toBeUndefined()
  })
})
