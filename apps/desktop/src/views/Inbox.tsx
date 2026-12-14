import { useEffect, useMemo, useState } from 'react'
import { attentionSessions, pendingApprovals, useStore } from '../store'
import { Badge, Button, EngineBullet, Icon, Kbd, ago, categoryLabel, sessionTone, shortId, statusLabel } from '../ui'

interface InboxProps {
  onStartSession?: () => void
  onOpenPalette?: () => void
}

export function Inbox({ onStartSession, onOpenPalette }: InboxProps) {
  const data = useStore()
  const ro = data.scope === 'viewer'
  const roTitle = ro ? 'needs an admin token' : undefined
  const approvals = useMemo(() => pendingApprovals(data), [data])
  const attention = useMemo(() => attentionSessions(data), [data])
  const recentSessions = useMemo(
    () =>
      Object.values(data.sessions)
        .sort((a, b) => b.created_at.localeCompare(a.created_at))
        .slice(0, 5),
    [data.sessions],
  )
  const [index, setIndex] = useState(0)
  const selected = approvals[Math.min(index, approvals.length - 1)]

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement
      if (e.metaKey || e.ctrlKey || e.altKey || t.closest('input, textarea, select')) return
      if (e.key === 'j') setIndex((i) => Math.min(i + 1, approvals.length - 1))
      else if (e.key === 'k') setIndex((i) => Math.max(i - 1, 0))
      else if (!ro && selected && (e.key === 'a' || e.key === 'd')) void data.resolve(selected.id, e.key === 'a')
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [approvals.length, selected, data])

  return (
    <div className="mx-auto max-w-3xl px-8 py-8">
      <header className="mb-6 flex items-end justify-between gap-4">
        <div>
          <h1 className="text-[22px] font-bold leading-tight tracking-tight">Inbox</h1>
          <p className="mt-0.5 text-[13.5px] text-ink-3">
            {approvals.length === 0 ? 'All clear — approvals and agent requests appear here.' : `${approvals.length} waiting for your decision`}
          </p>
        </div>
        {approvals.length > 0 && (
          <p className="flex items-center gap-2 text-xs text-ink-3">
            <span className="flex items-center gap-1"><Kbd>j</Kbd><Kbd>k</Kbd> move</span>
            <span className="flex items-center gap-1"><Kbd>a</Kbd> approve</span>
            <span className="flex items-center gap-1"><Kbd>d</Kbd> deny</span>
          </p>
        )}
      </header>

      <section aria-label="Waiting for you">
        {approvals.length === 0 && (
          <div className="rise rounded-2xl border border-line bg-surface px-6 py-10 text-center shadow-card">
            <div className="mx-auto mb-3 grid h-10 w-10 place-items-center rounded-xl bg-sunken text-ink-2">
              <Icon name="inbox" size={20} />
            </div>
            <p className="text-[15px] font-semibold text-ink">Nothing is waiting</p>
            <p className="mx-auto mt-1 max-w-sm text-[13px] text-ink-3">
              When an agent needs permission before editing files or running commands, it will pause here for you.
            </p>
            <div className="mt-5 flex flex-wrap items-center justify-center gap-2">
              {onStartSession && (
                <Button tone="primary" size="sm" icon="plus" onClick={onStartSession}>
                  Start a session
                </Button>
              )}
              <Button tone="default" size="sm" icon="route" onClick={() => data.setView('specs')}>
                Open Specs
              </Button>
              {onOpenPalette && (
                <Button tone="quiet" size="sm" icon="search" onClick={onOpenPalette}>
                  Jump anywhere
                </Button>
              )}
            </div>
          </div>
        )}
        <ul className="space-y-3">
          {approvals.map((a, i) => {
            const engine = data.sessions[a.session_id]?.engine_id ?? 'agent'
            const cat = categoryLabel(a.category)
            const on = a.id === selected?.id
            return (
              <li
                key={a.id}
                onClick={() => setIndex(i)}
                className={`rise rounded-xl border bg-surface p-4 shadow-card transition-all duration-150 ${on ? 'border-ink ring-2 ring-ink/10' : 'border-line'}`}
              >
                <div className="flex items-center gap-2.5">
                  <EngineBullet engine={engine} size={26} />
                  <div className="min-w-0 flex-1">
                    <p className="text-[14.5px] font-semibold leading-tight">
                      {engine} wants to {cat.verb}
                    </p>
                    <p className="flex items-center gap-1.5 text-xs text-ink-3">
                      <span className="mono text-ink-2">{a.tool_name}</span>
                      <span aria-hidden>·</span>
                      <button
                        className="num rounded underline-offset-2 hover:text-ink hover:underline"
                        onClick={(e) => {
                          e.stopPropagation()
                          data.openSession(a.session_id)
                        }}
                      >
                        session {shortId(a.session_id)}
                      </button>
                    </p>
                  </div>
                  <Badge tone={cat.tone}>{cat.badge}</Badge>
                  <span className="num w-16 text-right text-xs text-ink-3">{ago(a.created_at)}</span>
                </div>
                <pre className="mono mt-3 max-h-32 overflow-auto whitespace-pre-wrap rounded-lg border border-line bg-canvas px-3 py-2 text-[12.5px] leading-5 text-ink">
                  {a.subject}
                </pre>
                <div className="mt-3 flex gap-2">
                  <Button tone="primary" icon="check" disabled={ro} title={roTitle} onClick={() => void data.resolve(a.id, true)}>Approve</Button>
                  {a.category === 'mcp' && (
                    <Button
                      icon="check"
                      disabled={ro}
                      title={`Run ${a.tool_name} from now on without asking. Undo in Connections.`}
                      onClick={() => void data.resolve(a.id, true, true)}
                    >
                      Always allow {a.tool_name}
                    </Button>
                  )}
                  <Button tone="danger" icon="x" disabled={ro} title={roTitle} onClick={() => void data.resolve(a.id, false)}>Deny</Button>
                </div>
              </li>
            )
          })}
        </ul>
      </section>

      {attention.length > 0 && (
        <section className="mt-8" aria-label="Sessions needing a look">
          <h2 className="mb-2 flex items-center gap-2 text-[14px] font-semibold text-ink">
            Sessions needing a look <Badge tone="bad">{attention.length}</Badge>
          </h2>
          <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface shadow-card">
            {attention.map((s) => (
              <li key={s.id}>
                <button
                  onClick={() => data.openSession(s.id)}
                  className="flex w-full items-center gap-3 px-4 py-2.5 text-left transition-colors duration-150 hover:bg-canvas"
                >
                  <EngineBullet engine={s.engine_id} />
                  <span className="font-medium text-ink">{s.engine_id}</span>
                  <span className="mono text-xs text-ink-3">{shortId(s.id)}</span>
                  <Badge tone={sessionTone(s.status)}>{statusLabel(s.status)}</Badge>
                  <span className="num ml-auto text-xs text-ink-3">{ago(s.created_at)}</span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      {approvals.length === 0 && recentSessions.length > 0 && (
        <section className="mt-8" aria-label="Recent sessions">
          <div className="mb-2 flex items-center justify-between">
            <h2 className="text-[11.5px] font-semibold uppercase tracking-wider text-ink-3">Recent sessions</h2>
            <span className="text-xs text-ink-3">{Object.keys(data.sessions).length} total</span>
          </div>
          <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface shadow-card">
            {recentSessions.map((s) => (
              <li key={s.id}>
                <button
                  onClick={() => data.openSession(s.id)}
                  className="group flex w-full items-center gap-3 px-4 py-2.5 text-left transition-colors duration-150 hover:bg-canvas"
                >
                  <EngineBullet engine={s.engine_id} size={22} />
                  <span className="text-[13.5px] font-medium text-ink">{s.engine_id}</span>
                  <span className="mono text-xs text-ink-3">{shortId(s.id)}</span>
                  <Badge tone={sessionTone(s.status)}>{statusLabel(s.status)}</Badge>
                  <span className="num ml-auto text-xs text-ink-3">{ago(s.created_at)}</span>
                  <Icon name="chevron" size={14} className="text-line-strong transition-transform duration-150 group-hover:translate-x-0.5 group-hover:text-ink-2" />
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  )
}
