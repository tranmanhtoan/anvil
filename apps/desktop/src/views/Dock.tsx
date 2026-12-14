import { useEffect, useMemo, useState } from 'react'
import { type AdapterInfo, type DiskUsage, type Session, type SessionEvent, api } from '../api'
import { checkpoints, compactCount, contextSummary, formatBytes, quotaWindows, resetsIn, handoffPrompt, lastPrompt, usageSummary } from '../dock'
import { useStore } from '../store'
import { Button, Field, selectClass, shortSha } from '../ui'

function Bar({ pct }: { pct: number }) {
  return (
    <span className="h-1.5 w-24 overflow-hidden rounded-full bg-sunken" aria-hidden>
      <span className={`block h-full rounded-full ${pct > 80 ? 'bg-bad' : 'bg-ink'}`} style={{ width: `${pct}%` }} />
    </span>
  )
}
function CostMeter({ session, events, turns }: { session: Session; events: SessionEvent[]; turns: number }) {
  const usage = usageSummary(events)
  const context = contextSummary(events)
  const quota = quotaWindows(events)
  const [disk, setDisk] = useState<DiskUsage | null>(null)
  const turnsDone = events.filter((e) => e.kind === 'turn_complete').length
  useEffect(() => {
    if (session.status === 'done') return
    let live = true
    api.disk(session.id).then((d) => live && setDisk(d)).catch(() => live && setDisk(null))
    return () => { live = false }
  }, [session.id, session.status, turnsDone])
  const limit = session.budget_limit_usd
  const pct = limit ? Math.min(100, (session.spent_usd / limit) * 100) : 0
  return (
    <div
      className="num flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-ink-3"
      title="Metered spend of this session. Local and subscription engines report $0."
    >
      <span>
        ${session.spent_usd.toFixed(4)}
        {limit ? ` of $${limit.toFixed(2)}` : ' · no limit'}
      </span>
      {limit ? (
        <span className="h-1.5 w-24 overflow-hidden rounded-full bg-sunken" aria-hidden>
          <span className={`block h-full rounded-full ${pct > 80 ? 'bg-bad' : 'bg-ink'}`} style={{ width: `${pct}%` }} />
        </span>
      ) : null}
      <span>{turns} turn(s)</span>
      {context && (
        <span
          data-testid="context-meter"
          className="flex items-center gap-2"
          title="Context window of the model: size of the last prompt against the window the engine runs with."
        >
          context {compactCount(context.used)} of {compactCount(context.window)} · {compactCount(context.left)} left
          <Bar pct={context.percent} />
        </span>
      )}
      {disk && (
        <span data-testid="disk-meter" title="Space the sandbox copy and its shadow store take on disk, and what is free on that disk.">
          disk {formatBytes(disk.worktree_bytes + disk.shadow_bytes)}
          {disk.free_bytes !== null && ` · ${formatBytes(disk.free_bytes)} free`}
        </span>
      )}
      {quota.length > 0 ? (
        quota.map((w) => (
          <span key={w.label} data-testid="quota-meter" className="flex items-center gap-2" title="Usage limit of your account as the engine reports it after the last turn.">
            {w.label} {w.used_percent}% used · {100 - w.used_percent}% left
            <Bar pct={w.used_percent} />
            {resetsIn(w.resets_at, Date.now())}
          </span>
        ))
      ) : (
        <span title="Only Codex reports account usage limits through the interfaces Anvil uses.">quota not reported</span>
      )}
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
  const ro = useStore((s) => s.scope === 'viewer')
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
    <div className="space-y-2.5 border-t border-line bg-surface px-5 py-3 text-[13px]">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <span className="font-semibold text-ink-2">Time machine</span>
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
          <span className="text-ink-3">no checkpoints yet</span>
        )}
        {current && (
          <span data-testid="checkpoint-label" className="min-w-0 truncate text-ink-2">
            {current.label} <span className="mono text-ink-3">{shortSha(current.sha)}</span>
            {current.files.length > 0 && <span className="text-ink-3"> · {current.files.join(', ')}</span>}
          </span>
        )}
        <span className="ml-auto flex items-center gap-2">
          <Button
            icon="rewind"
            disabled={ro || closed || !current || index >= points.length - 1}
            onClick={() => current && onRewind(current.sha)}
            title={ro ? 'needs an admin token' : 'Restore the sandbox to the selected checkpoint'}
          >
            Rewind here
          </Button>
          <Button icon="fork" disabled={ro || closed || !current} onClick={startFork} title="Continue from the selected checkpoint with another engine">
            Fork…
          </Button>
        </span>
      </div>

      {forking && (
        <form
          className="rise flex flex-wrap items-end gap-3 rounded-lg border border-line bg-canvas p-3"
          onSubmit={(e) => { e.preventDefault(); void fork() }}
        >
          <div className="w-40">
            <Field label="Engine">
              <select value={engine} onChange={(e) => setEngine(e.target.value)} className={selectClass}>
                {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
              </select>
            </Field>
          </div>
          <div className="min-w-64 flex-1">
            <Field label="goal for the new agent">
              <input value={goal} onChange={(e) => setGoal(e.target.value)} className={selectClass} />
            </Field>
          </div>
          <Button tone="primary" type="submit">Create fork</Button>
          <Button tone="quiet" type="button" onClick={() => setForking(false)}>Cancel</Button>
        </form>
      )}

      <CostMeter session={session} events={events} turns={turns} />
    </div>
  )
}
