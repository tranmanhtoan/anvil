import { useEffect, useState } from 'react'
import { type EngineView, type FailoverRecord, type HealthStatus, api } from '../api'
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
