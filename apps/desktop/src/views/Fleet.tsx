import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { type Approval, type LogLine, type Session, type SessionEvent, api, fleetPath, readSse } from '../api'
import { checkpoints } from '../dock'
import { useStore } from '../store'
import { Badge, Button, Empty, Field, selectClass, sessionTone, shortId, shortSha, statusLabel } from '../ui'
import { DiffView } from './DiffView'

const NEEDS_ADMIN = 'needs an admin token'
const LOG_LINES = 200

/** Approve or reject an approval waiting on fleet instance `instanceId`. */
export const resolveFleetApproval = (instanceId: string, approvalId: string, approve: boolean) =>
  api.fleetResolve(approvalId, approve, instanceId)

function AddInstance() {
  const addFleetInstance = useStore((s) => s.addFleetInstance)
  const [name, setName] = useState('')
  const [url, setUrl] = useState('')
  const [token, setToken] = useState('')
  const [plain, setPlain] = useState(false)
  const submit = async () => {
    const ok = await addFleetInstance({ name, base_url: url, token, allow_plain_http: plain })
    // The token goes to the local daemon only; it is dropped from the page either way.
    setToken('')
    if (ok) {
      setName('')
      setUrl('')
    }
  }
  return (
    <form
      aria-label="Add instance"
      className="space-y-2.5 rounded-xl border border-line bg-surface p-4"
      onSubmit={(e) => {
        e.preventDefault()
        void submit()
      }}
    >
      <div className="grid gap-2.5 sm:grid-cols-2">
        <Field label="Name">
          <input className={selectClass} value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label="URL">
          <input className={`${selectClass} mono`} value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://host:7700" />
        </Field>
      </div>
      <Field label="Token of that daemon">
        <input type="password" autoComplete="off" className={`${selectClass} mono`} value={token} onChange={(e) => setToken(e.target.value)} />
      </Field>
      <label className="flex items-center gap-2 text-[12.5px] text-ink-2">
        <input type="checkbox" checked={plain} onChange={(e) => setPlain(e.target.checked)} />
        Allow plain HTTP to a non-loopback host
      </label>
      <Button tone="primary" size="sm" type="submit" disabled={!name.trim() || !url.trim() || !token.trim()}>
        Add instance
      </Button>
    </form>
  )
}

function LogPanel({ instanceId }: { instanceId: string }) {
  const [lines, setLines] = useState<LogLine[]>([])
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    const ctl = new AbortController()
    setLines([])
    readSse(
      api.fleetLogsUrl(instanceId),
      (m) => {
        try {
          const line = JSON.parse(m.data) as LogLine
          setLines((l) => [...l, line].slice(-LOG_LINES))
        } catch {
          // heartbeat or partial frame
        }
      },
      ctl.signal,
    ).catch(() => setFailed(true))
    return () => ctl.abort()
  }, [instanceId])
  return (
    <section aria-label="Logs">
      <h3 className="mb-1 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Logs</h3>
      <pre className="mono max-h-48 overflow-auto rounded-lg border border-line bg-canvas p-2 text-[11.5px] leading-5 text-ink-2">
        {failed && lines.length === 0 ? 'Log stream unavailable.' : lines.map((l) => `${l.level.padEnd(5)} ${l.message}`).join('\n')}
      </pre>
    </section>
  )
}

function RemoteSession({ instanceId, session, canWrite }: { instanceId: string; session: Session; canWrite: boolean }) {
  const setError = useStore((s) => s.setError)
  const [events, setEvents] = useState<SessionEvent[]>([])
  const [target, setTarget] = useState('')
  const [refresh, setRefresh] = useState(0)
  const load = useCallback(async () => {
    try {
      setEvents(await api.fleetEvents(session.id, instanceId))
    } catch (e) {
      setError((e as Error).message)
    }
  }, [instanceId, session.id, setError])
  useEffect(() => void load(), [load, refresh])
  const points = useMemo(() => checkpoints(events), [events])
  const fetchDiff = useCallback(() => api.fleetDiff(session.id, instanceId), [instanceId, session.id])
  const rollback = async () => {
    try {
      await api.fleetRewind(session.id, target, instanceId)
      setRefresh((r) => r + 1)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <div className="space-y-3 rounded-xl border border-line bg-surface p-4">
      <p className="flex items-center gap-2 text-[13px]">
        <span className="font-medium">{session.engine_id}</span>
        <span className="mono text-ink-3">{shortId(session.id)}</span>
        <Badge tone={sessionTone(session.status)}>{statusLabel(session.status)}</Badge>
      </p>
      <div className="flex flex-wrap items-end gap-2">
        <Field label="Roll back to">
          <select aria-label="Checkpoint" className={selectClass} value={target} onChange={(e) => setTarget(e.target.value)}>
            <option value="">Pick a checkpoint</option>
            {points.map((p) => (
              <option key={p.sha} value={p.sha}>
                {p.label} ({shortSha(p.sha)})
              </option>
            ))}
          </select>
        </Field>
        <Button icon="rewind" disabled={!canWrite || !target} title={canWrite ? undefined : NEEDS_ADMIN} onClick={() => void rollback()}>
          Roll back
        </Button>
      </div>
      <DiffView sessionId={session.id} refreshKey={refresh} checkpoint={null} disabled onComment={() => {}} fetchDiff={fetchDiff} />
    </div>
  )
}

function InstanceDetail({ instanceId, canWrite }: { instanceId: string; canWrite: boolean }) {
  const setError = useStore((s) => s.setError)
  const [sessions, setSessions] = useState<Session[]>([])
  const [approvals, setApprovals] = useState<Approval[]>([])
  const [open, setOpen] = useState<string | null>(null)
  const reload = useCallback(async () => {
    try {
      const [s, a] = await Promise.all([api.fleetSessions(instanceId), api.fleetApprovals(instanceId)])
      setSessions(s)
      setApprovals(a)
    } catch (e) {
      setError((e as Error).message)
    }
  }, [instanceId, setError])
  const reloadRef = useRef(reload)
  reloadRef.current = reload
  // Live updates through the proxied AG-UI stream; poll every 5 s if it fails.
  useEffect(() => {
    void reload()
    const ctl = new AbortController()
    let poll: ReturnType<typeof setInterval> | undefined
    readSse(fleetPath('/v1/stream', instanceId), () => void reloadRef.current(), ctl.signal).catch(() => {
      if (!ctl.signal.aborted) poll = setInterval(() => void reloadRef.current(), 5000)
    })
    return () => {
      ctl.abort()
      clearInterval(poll)
    }
  }, [instanceId, reload])
  const decide = async (a: Approval, approve: boolean) => {
    try {
      await resolveFleetApproval(instanceId, a.id, approve)
      await reload()
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const current = sessions.find((s) => s.id === open)
  return (
    <div className="space-y-4">
      <section aria-label="Waiting approvals">
        <h3 className="mb-1 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Waiting for approval</h3>
        {approvals.length === 0 && <p className="text-[13px] text-ink-3">Nothing is waiting.</p>}
        <ul className="space-y-2">
          {approvals.map((a) => (
            <li key={a.id} className="rounded-lg border border-line bg-surface p-3 text-[13px]">
              <p className="font-medium">{a.tool_name}</p>
              <pre className="mono mt-1 whitespace-pre-wrap text-[12px] text-ink-2">{a.subject}</pre>
              <div className="mt-2 flex gap-2">
                <Button tone="primary" size="sm" icon="check" disabled={!canWrite} title={canWrite ? undefined : NEEDS_ADMIN} onClick={() => void decide(a, true)}>
                  Approve
                </Button>
                <Button tone="danger" size="sm" icon="x" disabled={!canWrite} title={canWrite ? undefined : NEEDS_ADMIN} onClick={() => void decide(a, false)}>
                  Reject
                </Button>
              </div>
            </li>
          ))}
        </ul>
      </section>
      <section aria-label="Remote sessions">
        <h3 className="mb-1 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Sessions</h3>
        {sessions.length === 0 && <p className="text-[13px] text-ink-3">No sessions.</p>}
        <ul className="space-y-1">
          {sessions.map((s) => (
            <li key={s.id}>
              <button
                onClick={() => setOpen(open === s.id ? null : s.id)}
                aria-expanded={open === s.id}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] hover:bg-sunken"
              >
                <span className="font-medium">{s.engine_id}</span>
                <span className="mono text-ink-3">{shortId(s.id)}</span>
                <Badge tone={sessionTone(s.status)}>{statusLabel(s.status)}</Badge>
              </button>
            </li>
          ))}
        </ul>
      </section>
      {current && <RemoteSession instanceId={instanceId} session={current} canWrite={canWrite} />}
      <LogPanel instanceId={instanceId} />
    </div>
  )
}

/** Remote anvild instances, reached through this daemon so their tokens never enter the page. */
export function Fleet() {
  const { fleet, fleetDispatch, loadFleet, refreshFleetStatus, removeFleetInstance, scope } = useStore()
  const canWrite = scope !== 'viewer'
  useEffect(() => {
    if (canWrite) void loadFleet()
  }, [canWrite, loadFleet])
  useEffect(() => {
    for (const i of fleet.instances) if (!fleet.statuses[i.id]) void refreshFleetStatus(i.id)
  }, [fleet.instances, fleet.statuses, refreshFleetStatus])
  return (
    <div className="mx-auto max-w-3xl space-y-5 px-4 py-6 sm:px-8">
      <header>
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Fleet</h1>
        <p className="mt-0.5 text-[13.5px] text-ink-3">Other Anvil daemons you can watch and act on from here.</p>
      </header>
      {!canWrite ? (
        <Empty icon="alert">The fleet {NEEDS_ADMIN}.</Empty>
      ) : (
        <>
          <AddInstance />
          <ul className="space-y-2">
            {fleet.instances.map((i) => {
              const st = fleet.statuses[i.id]
              const selected = fleet.selected === i.id
              return (
                <li key={i.id} className="rounded-xl border border-line bg-surface p-3">
                  <div className="flex flex-wrap items-center gap-2 text-[13px]">
                    <button className="font-semibold text-ink" aria-expanded={selected} onClick={() => fleetDispatch({ type: 'select', id: selected ? null : i.id })}>
                      {i.name}
                    </button>
                    <span className="mono text-[12px] text-ink-3">{i.base_url}</span>
                    {st && (
                      <Badge tone={st.reachable ? 'good' : 'bad'}>
                        {st.reachable ? `up · ${st.latency_ms} ms` : 'unreachable'}
                      </Badge>
                    )}
                    {st?.pending_approvals ? <Badge tone="warn">{st.pending_approvals} waiting</Badge> : null}
                    <span className="ml-auto flex gap-1">
                      <Button size="sm" tone="quiet" icon="refresh" onClick={() => void refreshFleetStatus(i.id)}>
                        Status
                      </Button>
                      <Button size="sm" tone="quiet" icon="trash" aria-label={`Remove ${i.name}`} onClick={() => void removeFleetInstance(i.id)} />
                    </span>
                  </div>
                  {st?.error && <p className="mt-1 text-[12px] text-bad">{st.error}</p>}
                  {selected && (
                    <div className="mt-3">
                      <InstanceDetail instanceId={i.id} canWrite={canWrite} />
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        </>
      )}
    </div>
  )
}
