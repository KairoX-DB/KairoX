import { describe, expect, it } from 'vitest'
import { encodeBlock, idleSeconds, uiHeaders } from './esign.ts'

describe('electronic signature helpers', () => {
  it('encodes the block as base64url JSON', () => {
    const enc = encodeBlock({ password: 'pä/ss?', meaning: 'Approved', reason: 'CR-1' })
    expect(enc).not.toMatch(/[+/=]/)
    const b64 = enc.replace(/-/g, '+').replace(/_/g, '/')
    const bin = atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4))
    const text = new TextDecoder().decode(Uint8Array.from(bin, (c) => c.charCodeAt(0)))
    expect(JSON.parse(text)).toEqual({ password: 'pä/ss?', meaning: 'Approved', reason: 'CR-1' })
  })

  it('reports the idle time with every call', () => {
    expect(idleSeconds()).toBeGreaterThanOrEqual(0)
    expect(uiHeaders()['X-Requested-With']).toBe('KairoX-UI')
    expect(Number(uiHeaders()['X-KairoX-Idle'])).toBeGreaterThanOrEqual(0)
  })
})
