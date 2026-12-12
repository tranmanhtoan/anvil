import { FitAddon } from '@xterm/addon-fit'
import { Terminal as Xterm } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { useEffect, useRef, useState } from 'react'
import { terminalUrl } from '../api'

/** Escape-hatch shell in the session's worktree. Not an agent control channel. */
export function TerminalView({ sessionId }: { sessionId: string }) {
  const host = useRef<HTMLDivElement>(null)
  const [status, setStatus] = useState<'connecting' | 'open' | 'closed'>('connecting')

  useEffect(() => {
    const el = host.current
    if (!el) return
    const term = new Xterm({ fontSize: 13, cursorBlink: true, theme: { background: '#0b0e13' } })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(el)
    fit.fit()

    const ws = new WebSocket(terminalUrl(sessionId))
    ws.binaryType = 'arraybuffer'
    const encoder = new TextEncoder()
    const sendSize = () => {
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }))
    }
    ws.onopen = () => { setStatus('open'); sendSize(); term.focus() }
    ws.onmessage = (m) => { if (m.data instanceof ArrayBuffer) term.write(new Uint8Array(m.data)) }
    ws.onclose = () => { setStatus('closed'); term.write('\r\n[shell closed]\r\n') }
    const input = term.onData((d) => { if (ws.readyState === WebSocket.OPEN) ws.send(encoder.encode(d)) })
    const observer = new ResizeObserver(() => { fit.fit(); sendSize() })
    observer.observe(el)

    return () => {
      observer.disconnect()
      input.dispose()
      ws.close()
      term.dispose()
    }
  }, [sessionId])

  return (
    <div className="flex h-full flex-col">
      <div className="px-4 py-1 text-[11px] text-slate-500">
        Your own shell in this session's sandbox ({status}). Changes you make here show up in Changes.
      </div>
      <div ref={host} className="min-h-0 flex-1 px-2" aria-label="Terminal" />
    </div>
  )
}
