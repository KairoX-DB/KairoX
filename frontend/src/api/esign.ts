// Electronic signatures (ADR 0021) and idle sign-out for every API call.
//
// When the server answers 428 with `signature_required`, the request is
// shown to the signing dialog (components/SignatureDialog.tsx), which asks
// for the password, meaning and reason, and the request is sent again with
// the `X-KairoX-Signature` header. Call sites need no change.
//
// Every call also reports how long the user has been idle (no key press,
// click or touch), so background refreshes never keep a session alive past
// the server's idle limit.

export interface SignatureNeed {
  action: string
  meanings: string[]
  /** Set when the previous attempt was refused (wrong password, ...). */
  error?: string
}

export interface SignatureBlock {
  password: string
  meaning: string
  reason: string
}

type Signer = (need: SignatureNeed) => Promise<SignatureBlock | null>

let signer: Signer | null = null
let lastInput = Date.now()

if (typeof window !== 'undefined') {
  const mark = () => {
    lastInput = Date.now()
  }
  for (const ev of ['keydown', 'pointerdown', 'wheel', 'touchstart']) {
    window.addEventListener(ev, mark, { passive: true, capture: true })
  }
}

/** Register the dialog that asks for a signature (one at a time). */
export function setSigner(s: Signer | null) {
  signer = s
}

/** Seconds since the user last pressed a key, clicked or touched. */
export function idleSeconds() {
  return Math.max(0, Math.floor((Date.now() - lastInput) / 1000))
}

/** Headers every UI call carries: marks it as the UI's own, and the idle time. */
export function uiHeaders(): Record<string, string> {
  return { 'X-Requested-With': 'KairoX-UI', 'X-KairoX-Idle': String(idleSeconds()) }
}

/** base64url of UTF-8 JSON, for the signature header. */
export function encodeBlock(b: SignatureBlock) {
  const bytes = new TextEncoder().encode(JSON.stringify(b))
  let bin = ''
  for (const x of bytes) bin += String.fromCharCode(x)
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

/** `fetch`, asking for an electronic signature when the server requires one. */
export async function signedFetch(path: string, init: RequestInit): Promise<Response> {
  const withUi = (extra: Record<string, string> = {}): RequestInit => ({
    ...init,
    credentials: 'same-origin',
    headers: { ...(init.headers as Record<string, string> | undefined), ...uiHeaders(), ...extra },
  })
  let res = await fetch(path, withUi())
  if (res.status !== 428 || !signer) return res
  let need: SignatureNeed | undefined
  try {
    need = ((await res.clone().json()) as { signature_required?: SignatureNeed }).signature_required
  } catch {
    return res
  }
  if (!need) return res
  for (let attempt = 0; attempt < 3; attempt++) {
    const block = await signer(need)
    if (!block) return res
    res = await fetch(path, withUi({ 'X-KairoX-Signature': encodeBlock(block) }))
    if (res.status !== 403) return res
    let error = ''
    try {
      error = ((await res.clone().json()) as { errors?: string[] }).errors?.join('; ') ?? ''
    } catch {
      return res
    }
    if (!/signature/i.test(error)) return res
    need = { ...need, error }
  }
  return res
}
