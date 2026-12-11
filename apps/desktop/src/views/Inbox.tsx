import { useEffect, useMemo, useState } from 'react'
import { attentionSessions, pendingApprovals, useStore } from '../store'
import { Badge, Button, Empty, Kbd, ago, sessionTone } from '../ui'

const CATEGORY_TONE: Record<string, 'warn' | 'bad' | 'info'> = {
  git_push: 'bad',
  network: 'bad',
  shell_build: 'warn',
  shell_safe: 'info',
  fs_write: 'warn',
}

export function Inbox() {
  const data = useStore()
  const approvals = useMemo(() => pendingApprovals(data), [data])
  const attention = useMemo(() => attentionSessions(data), [data])
  const [index, setIndex] = useState(0)
  const selected = approvals[Math.min(index, approvals.length - 1)]

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement
      if (e.metaKey || e.ctrlKey || e.altKey || t.closest('input, textarea, select')) return
      if (e.key === 'j') setIndex((i) => Math.min(i + 1, approvals.length - 1))
      else if (e.key === 'k') setIndex((i) => Math.max(i - 1, 0))
      else if (selected && (e.key === 'a' || e.key === 'd')) void data.resolve(selected.id, e.key === 'a')
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [approvals.length, selected, data])

  return (
    <div className="mx-auto max-w-3xl space-y-6 p-6">
      <section>
        <h2 className="mb-2 flex items-center gap-2 text-sm font-semibold">
          Waiting for you <Badge tone={approvals.length ? 'warn' : 'neutral'}>{approvals.length}</Badge>
          <span className="ml-auto flex items-center gap-1 text-[11px] font-normal text-slate-500">
            <Kbd>j</Kbd><Kbd>k</Kbd> move <Kbd>a</Kbd> approve <Kbd>d</Kbd> deny
          </span>
        </h2>
        {approvals.length === 0 && <Empty>Nothing is waiting. Agents ask here before risky actions.</Empty>}
        <ul className="space-y-2">
          {approvals.map((a, i) => (
            <li
              key={a.id}
              onClick={() => setIndex(i)}
              className={`rounded border p-3 ${a.id === selected?.id ? 'border-sky-500/60 bg-sky-500/5' : 'border-slate-700/60 bg-slate-800/30'}`}
            >
              <div className="flex items-center gap-2">
                <Badge tone={CATEGORY_TONE[a.category] ?? 'neutral'}>{a.category}</Badge>
                <span className="font-medium">{a.tool_name}</span>
                <button className="text-xs text-sky-400 hover:underline" onClick={() => data.openSession(a.session_id)}>
                  session {a.session_id.slice(0, 8)}
                </button>
                <span className="ml-auto text-xs text-slate-500">{ago(a.created_at)}</span>
              </div>
              <pre className="mt-2 max-h-32 overflow-auto whitespace-pre-wrap rounded bg-black/30 p-2 text-xs">{a.subject}</pre>
              <div className="mt-2 flex gap-2">
                <Button tone="primary" onClick={() => void data.resolve(a.id, true)}>Approve</Button>
                <Button tone="danger" onClick={() => void data.resolve(a.id, false)}>Deny</Button>
              </div>
            </li>
          ))}
        </ul>
      </section>

      <section>
        <h2 className="mb-2 flex items-center gap-2 text-sm font-semibold">
          Sessions needing a look <Badge tone={attention.length ? 'bad' : 'neutral'}>{attention.length}</Badge>
        </h2>
        <ul className="space-y-1">
          {attention.map((s) => (
            <li key={s.id}>
              <button
                onClick={() => data.openSession(s.id)}
                className="flex w-full items-center gap-2 rounded border border-slate-700/60 bg-slate-800/30 px-3 py-2 text-left hover:bg-slate-800/60"
              >
                <Badge tone={sessionTone(s.status)}>{s.status.replace('_', ' ')}</Badge>
                <span>{s.engine_id}</span>
                <span className="text-slate-500">{s.id.slice(0, 8)}</span>
                <span className="ml-auto text-xs text-slate-500">{ago(s.created_at)}</span>
              </button>
            </li>
          ))}
        </ul>
      </section>
    </div>
  )
}
