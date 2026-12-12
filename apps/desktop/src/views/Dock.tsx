import { useEffect, useMemo, useState } from 'react'
import { type AdapterInfo, type Session, type SessionEvent, api } from '../api'
import { checkpoints, compactCount, handoffPrompt, lastPrompt, usageSummary } from '../dock'
import { useStore } from '../store'
import { Button, shortSha } from '../ui'

function CostMeter({ session, events, turns }: { session: Session; events: SessionEvent[]; turns: number }) {
  const usage = usageSummary(events)
  const limit = session.budget_limit_usd
  const pct = limit ? Math.min(100, (session.spent_usd / limit) * 100) : 0
  return (
    <div className="flex items-center gap-2 text-[11px] text-slate-400" title="Metered spend of this session. Local and subscription engines report $0.">
      <span>${session.spent_usd.toFixed(4)}{limit ? ` of $${limit.toFixed(2)}` : ' · no limit'}</span>
      {limit ? (
        <span className="h-1.5 w-24 overflow-hidden rounded bg-slate-700">
          <span className={`block h-full ${pct > 80 ? 'bg-red-400' : 'bg-sky-400'}`} style={{ width: `${pct}%` }} />
        </span>
      ) : null}
      <span>{turns} turn(s)</span>
      {usage && (
        <span title="Tokens the engine reported. Cache = share of the last prompt served from the server's KV cache (only when the server reports it).">
          {compactCount(usage.input)} in · {compactCount(usage.output)} out
          {usage.cachePercent !== null && ` · cache ${usage.cachePercent}%`}
        </span>
      )}
    </div>
  )
}

/** Bottom dock: time-machine slider over the session's checkpoints, rewind, fork to another
 *  engine, and the cost meter. */
export function Dock({ session, events, onRewind }: { session: Session; events: SessionEvent[]; onRewind: (sha: string) => void }) {
  const { openSession, setError } = useStore()
  const points = useMemo(() => checkpoints(events), [events])
  const [index, setIndex] = useState(Math.max(0, points.length - 1))
  const [forking, setForking] = useState(false)
  const [engines, setEngines] = useState<AdapterInfo[]>([])
  const [engine, setEngine] = useState('mock')
  const [goal, setGoal] = useState('')

  // Follow the newest checkpoint while the user has not moved the slider away from it.
  const [following, setFollowing] = useState(true)
  useEffect(() => {
    if (following) setIndex(Math.max(0, points.length - 1))
  }, [points.length, following])

  const turns = events.filter((e) => e.kind === 'turn_start').length
  const current = points[Math.min(index, points.length - 1)]
  const closed = session.status === 'done'

  const startFork = () => {
    setGoal(lastPrompt(events))
    setForking(true)
    if (engines.length === 0) void api.adapters().then(setEngines).catch((e: Error) => setError(e.message))
  }

  const fork = async () => {
    if (!current) return
    try {
      const { session: child, handoff } = await api.fork(session.id, engine, goal.trim() || 'Continue the task', current.sha)
      useStore.setState((s) => ({
        sessions: { ...s.sessions, [child.id]: child },
        drafts: { ...s.drafts, [child.id]: handoffPrompt(handoff) },
      }))
      setForking(false)
      openSession(child.id)
    } catch (e) {
      setError((e as Error).message)
    }
  }

  return (
    <div className="space-y-2 border-t border-slate-700/60 px-4 py-2 text-xs">
      <div className="flex items-center gap-3">
        <span className="text-slate-500">time machine</span>
        {points.length > 1 ? (
          <input
            type="range"
            aria-label="Checkpoint"
            min={0}
            max={points.length - 1}
            value={Math.min(index, points.length - 1)}
            onChange={(e) => { setIndex(Number(e.target.value)); setFollowing(Number(e.target.value) === points.length - 1) }}
            className="w-56"
          />
        ) : (
          <span className="text-slate-500">no checkpoints yet</span>
        )}
        {current && (
          <span data-testid="checkpoint-label" className="text-slate-300">
            {current.label} <span className="font-mono text-slate-500">{shortSha(current.sha)}</span>
            {current.files.length > 0 && <span className="text-slate-500"> · {current.files.join(', ')}</span>}
          </span>
        )}
        <span className="ml-auto flex items-center gap-2">
          <Button disabled={closed || !current || index >= points.length - 1} onClick={() => current && onRewind(current.sha)} title="Restore the sandbox to the selected checkpoint">
            Rewind here
          </Button>
          <Button disabled={closed || !current} onClick={startFork} title="Continue from the selected checkpoint with another engine">
            Fork…
          </Button>
        </span>
      </div>

      {forking && (
        <form className="flex flex-wrap items-end gap-2 rounded border border-slate-700/60 bg-slate-900 p-2" onSubmit={(e) => { e.preventDefault(); void fork() }}>
          <label className="flex flex-col gap-0.5">
            engine
            <select value={engine} onChange={(e) => setEngine(e.target.value)} className="rounded border border-slate-700 bg-slate-950 px-1.5 py-1">
              {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
            </select>
          </label>
          <label className="flex min-w-64 flex-1 flex-col gap-0.5">
            goal for the new agent
            <input value={goal} onChange={(e) => setGoal(e.target.value)} className="rounded border border-slate-700 bg-slate-950 px-1.5 py-1" />
          </label>
          <Button tone="primary" type="submit">Create fork</Button>
          <Button type="button" onClick={() => setForking(false)}>Cancel</Button>
        </form>
      )}

      <CostMeter session={session} events={events} turns={turns} />
    </div>
  )
}
