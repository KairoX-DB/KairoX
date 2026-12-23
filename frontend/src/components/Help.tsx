// The "?" next to a title or a field: a short explanation with an example, and a link to the full page in the docs.

import { IconExternalLink, IconQuestionMark, IconX } from '@tabler/icons-react'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Form, Overlay, Popover } from 'react-bootstrap'
import { docsUrl } from '../help/docsUrl.ts'
import { HELP, type HelpTopic } from '../help/topics.tsx'

/** `inside`: cover the nearest positioned parent (a dialog's panel) instead of floating over the page. */
export function Help({ topic, inside = false }: { topic: HelpTopic; inside?: boolean }) {
  const [open, setOpen] = useState(false)
  const button = useRef<HTMLButtonElement>(null)
  const panel = useRef<HTMLDivElement>(null)
  const { title, body, example, doc } = HELP[topic]
  const close = () => {
    setOpen(false)
    button.current?.focus()
  }

  // The panel is at the end of the page: move focus into it, so the link is one Tab away, and back on Esc.
  useEffect(() => {
    if (!open) return
    panel.current?.focus({ preventScroll: true })
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.stopPropagation()
      setOpen(false)
      button.current?.focus()
    }
    document.addEventListener('keydown', key, true)
    return () => document.removeEventListener('keydown', key, true)
  }, [open])

  const content = (
    <div ref={panel} tabIndex={-1} className="kx-help-body">
      <div className="kx-help-title">{title}</div>
      {body}
      {example && (
        <div className="kx-help-example">
          <div className="kx-help-example-head">Example</div>
          {example}
        </div>
      )}
      <a href={docsUrl(doc)} target="_blank" rel="noopener noreferrer" className="kx-help-link">
        Read more in the docs <IconExternalLink size={14} aria-hidden="true" />
      </a>
    </div>
  )

  return (
    <>
      <button
        ref={button}
        type="button"
        className={`kx-help${open ? ' open' : ''}`}
        aria-label={`Help: ${title}`}
        aria-expanded={open}
        title="What is this?"
        onClick={() => setOpen((v) => !v)}
      >
        <IconQuestionMark size={12} stroke={2.8} aria-hidden="true" />
      </button>
      {inside && open && (
        <div className="kx-help-inside" role="dialog" aria-label={title}>
          <button type="button" className="kx-icon-btn kx-help-close" onClick={close} aria-label="Close help">
            <IconX size={14} />
          </button>
          {content}
        </div>
      )}
      <Overlay
        target={button}
        show={open && !inside}
        placement="bottom"
        rootClose
        onHide={(e) => {
          // The button toggles by itself.
          if (!button.current?.contains(e.target as globalThis.Node)) setOpen(false)
        }}
        popperConfig={{ modifiers: [{ name: 'preventOverflow', options: { padding: 12, altAxis: true } }] }}
      >
        <Popover className="kx-help-pop" role="dialog" aria-label={title}>
          {content}
        </Popover>
      </Overlay>
    </>
  )
}

/** A field's label with its "?" beside it (outside the label, so clicking it does not focus the field). */
export function HelpLabel({ topic, inside, children }: { topic: HelpTopic; inside?: boolean; children: ReactNode }) {
  return (
    <div className="kx-help-label">
      <Form.Label className="mb-0">{children}</Form.Label>
      <Help topic={topic} inside={inside} />
    </div>
  )
}
