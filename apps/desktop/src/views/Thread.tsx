import { useEffect, useMemo, useRef, useState } from 'react'
import { type SessionEvent, api } from '../api'
import { useStore } from '../store'
import { Badge, Button, EngineBullet, Empty, Icon, sessionTone, shortSha, statusLabel } from '../ui'
import { DiffView } from './DiffView'
import { Dock } from './Dock'
import { TerminalView } from './Terminal'

const text = (v: unknown): string => (typeof v === 'string' ? v : v === undefined ? '' : JSON.stringify(v))

function EventRow({ e }: { e: SessionEvent }) {
  const p = e.payload
  switch (e.kind) {
    case 'turn_start':
      return (
        <div className="rise ml-auto max-w-[78%] whitespace-pre-wrap rounded-2xl rounded-br-md bg-accent-soft px-3.5 py-2.5 text-[14px] text-ink">
          {text(p.prompt)}
        </div>
      )
    case 'text_delta':
      if (p.compacted) return <p className="text-xs italic text-ink-3">{text(p.text)}</p>
      if (p.thinking === true) {
        return (
          <details className="max-w-[78%] text-ink-3">
            <summary className="cursor-pointer text-xs font-medium hover:text-ink-2">Reasoning</summary>
            <div className="mt-1 whitespace-pre-wrap border-l border-line pl-3 text-[13px]">{text(p.text)}</div>
          </details>
        )
      }
      if (p.final) {
        return (
          <div className="rise flex max-w-[78%] items-start gap-2.5 rounded-xl border border-ok/25 bg-ok-soft px-3.5 py-2.5 text-[14px] text-ink">
            <Icon name="check" size={17} className="mt-0.5 text-ok" />
            <span className="whitespace-pre-wrap">{text(p.text)}</span>
          </div>
        )
      }
      return (
        <div className="rise max-w-[78%] text-[14px] leading-relaxed">
          {typeof p.thinking === 'string' && p.thinking && (
            <details className="mb-1.5 text-ink-3">
              <summary className="cursor-pointer text-xs font-medium hover:text-ink-2">Reasoning</summary>
              <div className="mt-1 whitespace-pre-wrap border-l border-line pl-3 text-[13px]">{p.thinking}</div>
            </details>
          )}
          <span className="whitespace-pre-wrap">{text(p.text)}</span>
        </div>
      )
    case 'tool_call': {
      // `summary` is the engine's own one-line description (a command, a file name); otherwise
      // show the arguments, but not an empty `""` or `{}`.
      const raw = p.args ?? p.path
      const args = raw && JSON.stringify(raw) !== '{}' ? JSON.stringify(raw).slice(0, 160) : ''
      const shown = typeof p.summary === 'string' && p.summary ? p.summary : args
      return (
        <div className="flex max-w-full items-center gap-2 text-[12.5px] text-ink-3">
          <Icon name="wrench" size={14} />
          <span className="mono font-semibold text-ink">{text(p.tool)}</span>
          {shown && <span className="mono truncate">{shown}</span>}
        </div>
      )
    }
    case 'tool_result':
      return (
        <details className="max-w-full text-[12.5px] text-ink-3">
          <summary className="flex cursor-pointer items-center gap-2 hover:text-ink-2">
            <Icon name={p.ok === false ? 'x' : 'check'} size={14} className={p.ok === false ? 'text-bad' : 'text-ok'} />
            <span className="mono">{text(p.tool)}</span> result
          </summary>
          <pre className="mono mt-1.5 max-h-60 overflow-auto whitespace-pre-wrap rounded-lg border border-line bg-surface px-3 py-2 text-[12px] leading-5 text-ink-2">
            {text(p.output) || '(no output)'}
          </pre>
        </details>
      )
    case 'turn_complete': {
      const files = Array.isArray(p.changed_files) ? (p.changed_files as string[]) : []
      const started = p.phase === 'worktree_initialized'
      return (
        <div className="num flex items-center gap-3 pt-1 text-xs text-ink-3">
          <span className="h-px flex-1 bg-line" aria-hidden />
          <span>
            {started ? 'session started' : p.phase === 'discarded' ? 'session discarded' : p.phase === 'applied' ? 'applied to your project' : 'turn complete'}{files.length ? ` · ${files.length} file(s): ${files.slice(0, 4).join(', ')}` : ''}
            {e.shadow_sha && <span className="mono ml-2">{shortSha(e.shadow_sha)}</span>}
          </span>
          <span className="h-px flex-1 bg-line" aria-hidden />
        </div>
      )
    }
    case 'handoff':
      return (
        <div className="flex max-w-[78%] items-start gap-2.5 rounded-xl border border-line bg-surface px-3.5 py-2.5 text-[13px] text-ink-2 shadow-card">
          <Icon name="fork" size={16} className="mt-0.5 text-route-kiro" />
          <span>Handed over from {text(p.source_engine_id)}: {text(p.goal)}</span>
        </div>
      )
    case 'failover':
      return (
        <div className="flex max-w-[78%] items-start gap-2.5 rounded-xl border border-line bg-surface px-3.5 py-2.5 text-[13px] text-ink-2 shadow-card">
          <Icon name="fork" size={16} className="mt-0.5 text-route-kiro" />
          <span>Switched from {text(p.from_engine)} to {text(p.to_engine)}: {text(p.reason)}</span>
        </div>
      )
    case 'model_switch':
      return (
        <div className="text-xs text-ink-3">
          Model changed{p.to ? ` to ${text(p.to)}` : ''}
        </div>
      )
    case 'error':
      return (
        <div className="flex max-w-[78%] items-start gap-2.5 rounded-xl border border-bad/30 bg-bad-soft px-3.5 py-2.5 text-[13.5px] text-bad">
          <Icon name="alert" size={17} className="mt-0.5" />
          <span>{text(p.message)}</span>
        </div>
      )
    default:
      return <div className="text-xs text-ink-3">{e.kind.replace('_', ' ')}</div>
  }
}

export function Thread() {
  const { sessions, events, selectedSessionId, setError, drafts, projects, scope } = useStore()
  const session = selectedSessionId ? sessions[selectedSessionId] : undefined
  const list = useMemo(() => (session ? events[session.id] ?? [] : []), [events, session])
  const [prompt, setPrompt] = useState('')
  const [sending, setSending] = useState(false)
  const [tab, setTab] = useState<'conversation' | 'changes' | 'terminal'>('conversation')
  const [applyFiles, setApplyFiles] = useState<string[] | null>(null)
  const [applying, setApplying] = useState(false)
  const [discardOpen, setDiscardOpen] = useState(false)
  const [discarded, setDiscarded] = useState(false)
  const [applied, setApplied] = useState<{ files: string[]; root: string } | null>(null)
  const bottom = useRef<HTMLDivElement>(null)

  // A different session opens on its conversation, not on whatever tab the last one used.
  const sessionId = session?.id
  useEffect(() => {
    setTab('conversation')
    setSending(false)
    setApplyFiles(null)
    setApplied(null)
    setDiscardOpen(false)
    setDiscarded(false)
  }, [sessionId])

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

  if (!session) return <Empty icon="chat">Pick a session on the left, or create one.</Empty>
  const checkpoints = list.filter((e) => e.kind === 'turn_complete' && e.shadow_sha)
  // A viewer token reads the thread but cannot send, apply, discard or rewind.
  const closed = session.status === 'done' || scope === 'viewer'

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

  const project = projects.find((p) => p.id === session.project_id)

  /** Step one: show exactly which files would be copied into the user's folder. */
  const askApply = async () => {
    try {
      const { files } = await api.diff(session.id)
      if (files.length === 0) return setError('Nothing to apply yet: the agent has not changed any file.')
      setApplyFiles(files)
    } catch (e) {
      setError((e as Error).message)
    }
  }

  const doApply = async () => {
    setApplying(true)
    try {
      const r = await api.apply(session.id)
      setApplyFiles(null)
      setApplied({ files: r.files, root: project?.root_path ?? '' })
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setApplying(false)
    }
  }

  const doDiscard = async () => {
    setApplying(true)
    try {
      await api.discard(session.id)
      setDiscardOpen(false)
      setDiscarded(true)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setApplying(false)
    }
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
      <header className="flex items-center gap-3 border-b border-line bg-surface px-5 pt-3">
        <div className="flex min-w-0 flex-1 flex-col gap-2">
          <div className="flex items-center gap-2.5">
            <EngineBullet engine={session.engine_id} size={26} />
            <h1 className="text-[17px] font-bold leading-none tracking-tight">{session.engine_id}</h1>
            <Badge tone={sessionTone(session.status)}>{statusLabel(session.status)}</Badge>
            <Badge>{session.autonomy_tier.replace('_', ' ')}</Badge>
            {session.spent_usd > 0 && <span className="num text-xs text-ink-3">${session.spent_usd.toFixed(4)}</span>}
            <span className="mono ml-auto max-w-[32%] truncate text-xs text-ink-3" title={session.worktree_path}>
              {session.worktree_path}
            </span>
            <Button tone="quiet" icon="x" disabled={closed || session.status === 'running'} onClick={() => { setApplyFiles(null); setDiscardOpen(true) }}
              title="Throw this session's work away; nothing reaches your project">
              Discard
            </Button>
            <Button tone="primary" icon="check" disabled={closed || session.status === 'running'} onClick={() => { setDiscardOpen(false); void askApply() }}
              title="Copy this session's changes into your project folder (uncommitted)">
              Apply to project
            </Button>
          </div>
          <div role="tablist" className="-mb-px flex gap-5">
            {(['conversation', 'changes', 'terminal'] as const).map((t) => (
              <button
                key={t}
                role="tab"
                aria-selected={tab === t}
                onClick={() => setTab(t)}
                className={`flex items-center gap-1.5 border-b-2 pb-2.5 pt-1 text-[13.5px] font-medium transition-colors duration-150 ${
                  tab === t ? 'border-ink text-ink' : 'border-transparent text-ink-3 hover:text-ink-2'
                }`}
              >
                <Icon name={t === 'conversation' ? 'chat' : t === 'changes' ? 'diff' : 'terminal'} size={15} />
                {t === 'conversation' ? 'Conversation' : t === 'changes' ? 'Changes' : 'Terminal'}
              </button>
            ))}
          </div>
        </div>
      </header>

      {applyFiles && (
        <div role="dialog" aria-label="Apply to project" className="rise border-b border-line bg-accent-soft px-5 py-3 text-[13.5px]">
          <p className="font-semibold">
            Copy {applyFiles.length} file(s) into {project?.root_path ?? 'your project'}?
          </p>
          <p className="mono mt-1 max-h-24 overflow-auto text-[12.5px] text-ink-2">{applyFiles.join('\n')}</p>
          <p className="mt-1 text-xs text-ink-3">They are copied uncommitted, so you can review them with git diff. This session is closed afterwards.</p>
          <div className="mt-2.5 flex gap-2">
            <Button tone="primary" icon="check" disabled={applying} onClick={() => void doApply()}>{applying ? 'Applying…' : 'Apply'}</Button>
            <Button tone="quiet" disabled={applying} onClick={() => setApplyFiles(null)}>Cancel</Button>
          </div>
        </div>
      )}
      {discardOpen && (
        <div role="dialog" aria-label="Discard session" className="rise border-b border-line bg-bad-soft px-5 py-3 text-[13.5px]">
          <p className="font-semibold">Discard this session?</p>
          <p className="mt-1 text-xs text-ink-2">
            Its sandbox copy and checkpoints are deleted. Nothing is applied to {project?.root_path ?? 'your project'}. This cannot be undone.
          </p>
          <div className="mt-2.5 flex gap-2">
            <Button tone="danger" icon="x" disabled={applying} onClick={() => void doDiscard()}>{applying ? 'Discarding…' : 'Discard session'}</Button>
            <Button tone="quiet" disabled={applying} onClick={() => setDiscardOpen(false)}>Keep it</Button>
          </div>
        </div>
      )}
      {discarded && (
        <div role="status" className="rise flex items-start gap-2.5 border-b border-line bg-sunken px-5 py-3 text-[13.5px] text-ink-2">
          <Icon name="check" size={17} className="mt-0.5" />
          <span>Session discarded. Nothing was applied to your project.</span>
        </div>
      )}
      {applied && (
        <div role="status" className="rise flex items-start gap-2.5 border-b border-ok/25 bg-ok-soft px-5 py-3 text-[13.5px]">
          <Icon name="check" size={17} className="mt-0.5 text-ok" />
          <span>
            Applied {applied.files.length} file(s) to {applied.root}. They are not committed: review with <code>git diff</code>.
          </span>
        </div>
      )}

      {tab === 'changes' && !closed && (
        <div className="flex-1 overflow-auto bg-canvas">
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
        <div className="min-h-0 flex-1 bg-surface"><TerminalView sessionId={session.id} /></div>
      )}
      {tab === 'terminal' && closed && <Empty icon="terminal">This session was applied; its sandbox is gone.</Empty>}
      {tab === 'changes' && closed && <Empty icon="diff">This session was applied; there are no pending changes.</Empty>}
      <div className={`flex-1 space-y-3.5 overflow-auto px-6 py-5 ${tab !== 'conversation' ? 'hidden' : ''}`}>
        {list.length === 0 && <Empty icon="chat">No events yet. Send the first instruction below.</Empty>}
        {list.map((e) => <EventRow key={e.seq} e={e} />)}
        {session.status === 'running' && (
          <div className="flex items-center gap-2 text-[13px] text-accent">
            <span className="station-running h-2 w-2 rounded-full bg-accent" /> working…
          </div>
        )}
        <div ref={bottom} />
      </div>

      <Dock session={session} events={list} onRewind={(sha) => void rewind(sha)} />

      <form
        className="flex items-end gap-3 border-t border-line bg-surface px-5 py-3"
        onSubmit={(e) => { e.preventDefault(); send() }}
      >
        <textarea
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); send() } }}
          rows={2}
          disabled={closed}
          placeholder={closed ? 'This session was applied; start a new one.' : 'What should the agent do?  (Ctrl/Cmd+Enter to send)'}
          className="min-h-[3.25rem] flex-1 resize-none rounded-lg border border-line-strong bg-surface px-3 py-2 text-[14px] placeholder:text-ink-3 hover:border-ink-3 focus:border-ink disabled:bg-sunken disabled:opacity-60"
        />
        <Button tone="primary" icon="send" disabled={closed || sending || !prompt.trim()}>{sending ? 'Sending…' : 'Send'}</Button>
      </form>
    </div>
  )
}
