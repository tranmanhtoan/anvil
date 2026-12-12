import { FitAddon } from '@xterm/addon-fit'
import { Terminal as Xterm } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { useEffect, useRef, useState } from 'react'
import { terminalUrl } from '../api'

/** Matches the app's light surface; ANSI colours are darkened so they read on white. */
const LIGHT_TERMINAL = {
  background: '#ffffff',
  foreground: '#12151a',
  cursor: '#12151a',
  cursorAccent: '#ffffff',
  selectionBackground: '#cfdcff',
  black: '#12151a',
  red: '#b7222a',
  green: '#0f7a56',
  yellow: '#8f5300',
  blue: '#1d4ed8',
  magenta: '#8a3fb8',
  cyan: '#0a7a9c',
  white: '#c9cfd8',
  brightBlack: '#636c7a',
  brightRed: '#d23a42',
  brightGreen: '#16966b',
  brightYellow: '#a96800',
  brightBlue: '#2457ff',
  brightMagenta: '#a352d6',
  brightCyan: '#1593b8',
  brightWhite: '#f4f5f7',
}

/** Escape-hatch shell in the session's worktree. Not an agent control channel. */
export function TerminalView({ sessionId }: { sessionId: string }) {
  const host = useRef<HTMLDivElement>(null)
  const [status, setStatus] = useState<'connecting' | 'open' | 'closed'>('connecting')

  useEffect(() => {
    const el = host.current
    if (!el) return
    const term = new Xterm({
      fontSize: 13,
      fontFamily: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
      cursorBlink: true,
      theme: LIGHT_TERMINAL,
    })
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
      <div className="border-b border-line px-5 py-2 text-[12.5px] text-ink-3">
        Your own shell in this session's sandbox ({status}). Changes you make here show up in Changes.
      </div>
      <div ref={host} className="min-h-0 flex-1 px-4 py-2" aria-label="Terminal" />
    </div>
  )
}
