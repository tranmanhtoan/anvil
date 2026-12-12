import { useEffect, useMemo, useRef, useState } from 'react'
import { type SessionEvent, api } from '../api'
import { useStore } from '../store'
import { Badge, Button, Empty, sessionTone, shortSha } from '../ui'
import { DiffView } from './DiffView'
import { Dock } from './Dock'
import { TerminalView } from './Terminal'

const text = (v: unknown): string => (typeof v === 'string' ? v : v === undefined ? '' : JSON.stringify(v))

function EventRow({ e }: { e: SessionEvent }) {
  const p = e.payload
  switch (e.kind) {
    case 'turn_start':
      return <div className="ml-auto max-w-[80%] rounded bg-sky-600/20 px-3 py-2 whitespace-pre-wrap">{text(p.prompt)}</div>
    case 'text_delta':
      if (p.compacted) return <div className="text-[11px] italic text-slate-500">{text(p.text)}</div>
      return (
        <div className={`max-w-[85%] whitespace-pre-wrap ${p.final ? 'rounded border border-emerald-500/30 bg-emerald-500/5 px-3 py-2' : ''}`}>
          {typeof p.thinking === 'string' && p.thinking && (
            <details className="mb-1 text-slate-500">
              <summary className="cursor-pointer text-xs">thinking</summary>
              <div className="whitespace-pre-wrap text-xs">{p.thinking}</div>
            </details>
          )}
          {text(p.text)}
        </div>
      )
    case 'tool_call':
      return (
        <div className="font-mono text-xs text-slate-400">
          ▸ <span className="text-slate-200">{text(p.tool)}</span> {JSON.stringify(p.args ?? p.path ?? '').slice(0, 160)}
        </div>
      )
    case 'tool_result':
      return (
        <details className="font-mono text-xs text-slate-500">
          <summary className="cursor-pointer">
            {p.ok === false ? <span className="text-red-400">✗</span> : <span className="text-emerald-400">✓</span>} {text(p.tool)} result
          </summary>
          <pre className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap rounded bg-black/30 p-2">{text(p.output)}</pre>
        </details>
      )
    case 'turn_complete': {
      const files = Array.isArray(p.changed_files) ? (p.changed_files as string[]) : []
      return (
        <div className="border-t border-slate-700/50 pt-1 text-[11px] text-slate-500">
          turn complete{files.length ? ` · ${files.length} file(s): ${files.slice(0, 4).join(', ')}` : ''}
          {e.shadow_sha && <span className="ml-2 font-mono">{shortSha(e.shadow_sha)}</span>}
        </div>
      )
    }
    case 'handoff':
      return (
        <div className="rounded border border-violet-500/30 bg-violet-500/5 px-3 py-2 text-xs text-violet-200">
          Handed over from {text(p.source_engine_id)}: {text(p.goal)}
        </div>
      )
    case 'error':
      return <div className="rounded border border-red-500/40 bg-red-500/10 px-3 py-2 text-red-300">{text(p.message)}</div>
    default:
      return <div className="text-[11px] text-slate-500">{e.kind.replace('_', ' ')}</div>
  }
}

export function Thread() {
  const { sessions, events, selectedSessionId, setError, drafts } = useStore()
  const session = selectedSessionId ? sessions[selectedSessionId] : undefined
  const list = useMemo(() => (session ? events[session.id] ?? [] : []), [events, session])
  const [prompt, setPrompt] = useState('')
  const [sending, setSending] = useState(false)
  const [tab, setTab] = useState<'conversation' | 'changes' | 'terminal'>('conversation')
  const bottom = useRef<HTMLDivElement>(null)

  const draft = session ? drafts[session.id] : undefined
  useEffect(() => {
    if (session && draft !== undefined) {
      setPrompt(draft)
      useStore.setState((s) => ({ drafts: Object.fromEntries(Object.entries(s.drafts).filter(([k]) => k !== session.id)) }))
    }
  }, [session, draft])

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: 'end' })
  }, [list.length])

  if (!session) return <Empty>Pick a session on the left, or create one.</Empty>
  const checkpoints = list.filter((e) => e.kind === 'turn_complete' && e.shadow_sha)
  const closed = session.status === 'done'

  const sendPrompt = async (q: string) => {
    if (!q || sending) return
    setSending(true)
    try {
      await api.sendTurn(session.id, q)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setSending(false)
    }
  }

  const send = () => {
    const q = prompt.trim()
    setPrompt('')
    void sendPrompt(q)
  }

  const comment = (q: string) => {
    setTab('conversation')
    void sendPrompt(q)
  }

  const rewind = async (sha: string) => {
    if (!window.confirm(`Restore the sandbox to checkpoint ${shortSha(sha)}? Later changes stay recoverable.`)) return
    try {
      await api.rewind(session.id, sha)
    } catch (e) {
      setError((e as Error).message)
    }
  }

  return (
    <div className="flex h-full flex-col">
      <header className="flex items-center gap-2 border-b border-slate-700/60 px-4 py-2">
        <span className="font-medium">{session.engine_id}</span>
        <Badge tone={sessionTone(session.status)}>{session.status.replace('_', ' ')}</Badge>
        <Badge>{session.autonomy_tier.replace('_', ' ')}</Badge>
        {session.spent_usd > 0 && <span className="text-xs text-slate-500">${session.spent_usd.toFixed(4)}</span>}
        <div role="tablist" className="ml-3 flex gap-1">
          {(['conversation', 'changes', 'terminal'] as const).map((t) => (
            <button
              key={t}
              role="tab"
              aria-selected={tab === t}
              onClick={() => setTab(t)}
              className={`rounded px-2 py-0.5 text-xs ${tab === t ? 'bg-slate-700' : 'text-slate-400 hover:bg-slate-800'}`}
            >
              {t === 'conversation' ? 'Conversation' : t === 'changes' ? 'Changes' : 'Terminal'}
            </button>
          ))}
        </div>
        <span className="ml-auto truncate font-mono text-[11px] text-slate-500" title={session.worktree_path}>{session.worktree_path}</span>
      </header>

      {tab === 'changes' && !closed && (
        <div className="flex-1 overflow-auto">
          <DiffView
            sessionId={session.id}
            refreshKey={list.length}
            checkpoint={checkpoints[checkpoints.length - 1]?.shadow_sha ?? null}
            disabled={sending}
            onComment={comment}
          />
        </div>
      )}
      {tab === 'terminal' && !closed && (
        <div className="min-h-0 flex-1"><TerminalView sessionId={session.id} /></div>
      )}
      {tab === 'terminal' && closed && <Empty>This session was applied; its sandbox is gone.</Empty>}
      {tab === 'changes' && closed && <Empty>This session was applied; there are no pending changes.</Empty>}
      <div className={`flex-1 space-y-3 overflow-auto p-4 ${tab !== 'conversation' ? 'hidden' : ''}`}>
        {list.length === 0 && <Empty>No events yet. Send the first instruction below.</Empty>}
        {list.map((e) => <EventRow key={e.seq} e={e} />)}
        {session.status === 'running' && <div className="text-xs text-sky-300">working…</div>}
        <div ref={bottom} />
      </div>

      <Dock session={session} events={list} onRewind={(sha) => void rewind(sha)} />

      <form
        className="flex gap-2 border-t border-slate-700/60 p-3"
        onSubmit={(e) => { e.preventDefault(); send() }}
      >
        <textarea
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); send() } }}
          rows={2}
          disabled={closed}
          placeholder={closed ? 'This session was applied; start a new one.' : 'What should the agent do?  (Ctrl/Cmd+Enter to send)'}
          className="flex-1 resize-none rounded border border-slate-700 bg-slate-900 p-2 disabled:opacity-50"
        />
        <Button tone="primary" disabled={closed || sending || !prompt.trim()}>{sending ? 'Sending…' : 'Send'}</Button>
      </form>
    </div>
  )
}
