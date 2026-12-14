import { useEffect, useState } from 'react'
import { type EngineView, type FailoverRecord, type HealthStatus, type RouteSuggestion, api } from '../api'
import { useStore } from '../store'
import { Badge } from '../ui'

const HEALTH_TONE: Record<HealthStatus, 'good' | 'warn' | 'bad' | 'info'> = {
  healthy: 'good',
  degraded: 'warn',
  down: 'bad',
  probation: 'info',
}

export function HealthBadge({ status }: { status: HealthStatus }) {
  return <Badge tone={HEALTH_TONE[status]}>{status}</Badge>
}

/** Every engine with its role, health and 7-day numbers. */
export function TeamTable({ engines }: { engines: EngineView[] }) {
  return (
    <table className="w-full text-left text-[13px]">
      <thead className="text-[11px] uppercase tracking-wider text-ink-3">
        <tr>
          <th className="py-1.5 pr-3 font-semibold">Engine</th>
          <th className="py-1.5 pr-3 font-semibold">Role</th>
          <th className="py-1.5 pr-3 font-semibold">Health</th>
          <th className="py-1.5 pr-3 text-right font-semibold">Done / failed</th>
        </tr>
      </thead>
      <tbody>
        {engines.map((e) => (
          <tr key={e.engine_id} className="border-t border-line">
            <td className="py-1.5 pr-3 font-medium text-ink">
              {e.display_name}
              {!e.installed && <span className="ml-1.5 text-[11px] text-ink-3">not installed</span>}
            </td>
            <td className="py-1.5 pr-3 text-ink-2">
              {e.role ?? '–'}
              {e.role && !e.enabled && ' (off)'}
            </td>
            <td className="py-1.5 pr-3">
              <HealthBadge status={e.health.status} />
            </td>
            <td className="num py-1.5 pr-3 text-right text-ink-2">
              {e.stats7d.done} / {e.stats7d.failed}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  )
}

/** The router's ranking for a task: score and one line per reason. */
export function RouteRanking({ result }: { result: RouteSuggestion }) {
  if (result.ranked.length === 0) return <p className="text-[13px] text-ink-3">No eligible engine for a {result.task_type} task.</p>
  return (
    <ol className="space-y-2 text-[13px]">
      {result.ranked.map((e, i) => (
        <li key={e.engine_id}>
          <span className="font-medium text-ink">
            {i + 1}. {e.engine_id}
          </span>{' '}
          <span className="num text-ink-2">{e.score.toFixed(2)}</span>
          <ul className="ml-4 text-ink-3">
            {e.reasons.map((r) => (
              <li key={r}>{r}</li>
            ))}
          </ul>
        </li>
      ))}
    </ol>
  )
}
function RoutePanel() {
  const setError = useStore((s) => s.setError)
  const [prompt, setPrompt] = useState('')
  const [result, setResult] = useState<RouteSuggestion | null>(null)
  const rank = () => api.routeSuggest(prompt.trim()).then(setResult).catch((e: Error) => setError(e.message))
  return (
    <section>
      <h2 className="mb-1.5 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Which engine for this task?</h2>
      <div className="mb-2 flex gap-2">
        <input
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          placeholder="Describe the task"
          className="min-w-0 flex-1 rounded-lg border border-line bg-surface px-3 py-1.5 text-[13px]"
        />
        <button type="button" disabled={!prompt.trim()} onClick={rank} className="rounded-lg border border-line px-3 py-1.5 text-[13px] disabled:opacity-50">
          Rank
        </button>
      </div>
      {result && <RouteRanking result={result} />}
    </section>
  )
}
export function Team() {
  const setError = useStore((s) => s.setError)
  const [engines, setEngines] = useState<EngineView[]>([])
  const [failovers, setFailovers] = useState<FailoverRecord[]>([])
  useEffect(() => {
    api.teamEngines().then(setEngines).catch((e: Error) => setError(e.message))
    api.teamFailovers().then(setFailovers).catch((e: Error) => setError(e.message))
  }, [setError])
  return (
    <div className="mx-auto max-w-3xl space-y-5 px-4 py-6 sm:px-8">
      <header>
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Team</h1>
        <p className="mt-0.5 text-[13.5px] text-ink-3">Engines, their roles and health. Change roles with `anvil team set`.</p>
      </header>
      <div className="overflow-x-auto rounded-xl border border-line bg-surface px-4 py-2">
        <TeamTable engines={engines} />
      </div>
      <RoutePanel />
      <section>
        <h2 className="mb-1.5 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Recent failovers</h2>
        {failovers.length === 0 ? (
          <p className="text-[13px] text-ink-3">No failovers yet.</p>
        ) : (
          <ul className="space-y-1 text-[13px]">
            {failovers.map((f) => (
              <li key={f.id} className="text-ink-2">
                {f.from_engine} → {f.to_engine} <span className="text-ink-3">({f.reason})</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  )
}
