import { Fragment, useCallback, useEffect, useRef, useState } from 'react'
import { type AdapterInfo, type AutonomyTier, type SpecTaskView, type SpecView, type SpecsResponse, api } from '../api'
import { useStore } from '../store'
import { Badge, Button, Empty, Field, Icon, selectClass, taskTone } from '../ui'

/** A station on the route: hollow = not started, pulsing = running, solid = done, red = failed. */
function Station({ state }: { state: SpecTaskView['state'] }) {
  const base = 'absolute left-0 top-3.5 grid h-[18px] w-[18px] place-items-center rounded-full border-2'
  switch (state) {
    case 'done':
      return (
        <span className={`${base} border-ink bg-ink text-white`} aria-hidden>
          <Icon name="check" size={11} />
        </span>
      )
    case 'running':
    case 'verifying':
      return <span className={`${base} station-running border-accent bg-accent`} aria-hidden />
    case 'blocked':
      return (
        <span className={`${base} border-bad bg-bad text-white`} aria-hidden>
          <Icon name="x" size={11} />
        </span>
      )
    default:
      return <span className={`${base} border-ink-3 bg-surface`} aria-hidden />
  }
}

function RouteBoard({ spec, onOpen }: { spec: SpecView; onOpen: (sessionId: string) => void }) {
  const waves = Array.from({ length: spec.wave_count }, (_, i) => spec.tasks.filter((t) => t.wave === i))
  return (
    <div className="flex items-stretch gap-1 overflow-x-auto pb-2">
      {waves.map((tasks, i) => (
        <Fragment key={i}>
          {i > 0 && (
            <div className="flex w-8 shrink-0 items-start justify-center pt-[18px] text-line-strong" aria-hidden>
              <Icon name="chevron" size={18} />
            </div>
          )}
          <section className="min-w-60 flex-1" aria-label={`Wave ${i + 1}`}>
            <h4 className="mb-2 px-1 text-[13px] font-semibold text-ink-2">Wave {i + 1}</h4>
            <ol className="relative">
              {/* the track the stations sit on */}
              <span className="absolute bottom-6 left-[8px] top-6 w-0.5 bg-line-strong" aria-hidden />
              {tasks.map((t) => (
                <li key={t.key} className="relative pb-2.5 pl-8">
                  <Station state={t.state} />
                  <div className={`rounded-lg border bg-surface px-3 py-2.5 shadow-card ${t.state === 'blocked' ? 'border-bad/40' : 'border-line'}`}>
                    <div className="flex items-center gap-2">
                      <span className="num mono text-xs font-semibold text-ink-2">{t.key}</span>
                      <Badge tone={taskTone(t.state)}>{t.state === 'blocked' ? 'failed' : t.state}</Badge>
                      {t.session_id && (
                        <button
                          className="ml-auto rounded text-xs font-medium text-accent underline-offset-2 hover:underline"
                          onClick={() => onOpen(t.session_id!)}
                        >
                          Open session
                        </button>
                      )}
                    </div>
                    <p className="mt-1 text-[13.5px] leading-snug">{t.title}</p>
                    {t.depends_on.length > 0 && <p className="num mt-1 text-xs text-ink-3">after {t.depends_on.join(', ')}</p>}
                  </div>
                </li>
              ))}
            </ol>
          </section>
        </Fragment>
      ))}
    </div>
  )
}

export function Specs() {
  const { projects, projectId, setProject, openSession, setError } = useStore()
  const [engines, setEngines] = useState<AdapterInfo[]>([])
  const [engine, setEngine] = useState('mock')
  const [tier, setTier] = useState<AutonomyTier>('medium')
  const [res, setRes] = useState<SpecsResponse | null>(null)
  const [busy, setBusy] = useState(false)
  const [note, setNote] = useState('')

  useEffect(() => { void api.adapters().then(setEngines).catch((e: Error) => setError(e.message)) }, [setError])

  // Responses can arrive out of order (poll vs. rescan); only the newest request may win.
  const issued = useRef(0)
  const applied = useRef(0)
  const show = useCallback((r: SpecsResponse, id: number) => {
    if (id > applied.current) {
      applied.current = id
      setRes(r)
    }
  }, [])

  const scan = useCallback(async () => {
    if (!projectId) return
    const id = ++issued.current
    try { show(await api.scanSpecs(projectId), id) } catch (e) { setError((e as Error).message) }
  }, [projectId, setError, show])

  useEffect(() => { void scan() }, [scan])

  // While a run is in flight the daemon updates task rows as they finish; poll to show it.
  useEffect(() => {
    if (!busy || !projectId) return
    const t = setInterval(() => {
      const id = ++issued.current
      void api.specs(projectId).then((r) => show(r, id)).catch(() => {})
    }, 1500)
    return () => clearInterval(t)
  }, [busy, projectId, show])

  const run = async (specId: string, all: boolean) => {
    if (!projectId) return
    setBusy(true)
    setNote('')
    try {
      const r = await api.runWave(specId, projectId, engine, tier, all)
      const failed = r.runs.filter((x) => x.state === 'blocked')
      setNote(
        r.runs.length === 0
          ? 'No task is ready to run.'
          : `Ran ${r.runs.length} task(s)${failed.length ? `, ${failed.length} failed: ${failed.map((f) => `${f.key}: ${f.error ?? ''}`).join('; ')}` : ''}. ${r.remaining} left.`,
      )
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
      await scan()
    }
  }

  if (projects.length === 0) {
    return (
      <Empty icon="route">
        No project yet. Run <code>anvil ask</code> or <code>anvil spec list</code> in a git folder to register one.
      </Empty>
    )
  }

  return (
    <div className="mx-auto max-w-6xl px-8 py-8">
      <header className="mb-5">
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Specs</h1>
        <p className="text-[13.5px] text-ink-3">Tasks run in waves: a task starts when everything it depends on is done.</p>
      </header>

      <div className="mb-5 flex flex-wrap items-end gap-3 rounded-xl border border-line bg-surface p-3 shadow-card">
        <div className="w-44"><Field label="Project">
          <select value={projectId ?? ''} onChange={(e) => setProject(e.target.value)} className={selectClass}>
            {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </Field></div>
        <div className="w-40"><Field label="Engine">
          <select value={engine} onChange={(e) => setEngine(e.target.value)} className={selectClass}>
            {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
          </select>
        </Field></div>
        <div className="w-40"><Field label="Autonomy">
          <select value={tier} onChange={(e) => setTier(e.target.value as AutonomyTier)} className={selectClass}>
            {(['read_only', 'low', 'medium', 'high'] as const).map((t) => <option key={t} value={t}>{t.replace('_', ' ')}</option>)}
          </select>
        </Field></div>
        <Button onClick={() => void scan()} disabled={busy}>Rescan</Button>
      </div>

      {note && <p role="status" className="mb-4 rounded-lg bg-sunken px-3 py-2 text-[13px] text-ink-2">{note}</p>}
      {res?.issues.map((i) => (
        <div key={i.spec_id} className="mb-4 flex items-start gap-2 rounded-lg border border-bad/30 bg-bad-soft px-3 py-2 text-[13px] text-bad">
          <Icon name="alert" size={16} className="mt-0.5" />
          <span><strong>{i.spec_id}</strong>: {i.message}</span>
        </div>
      ))}
      {res && res.specs.length === 0 && res.issues.length === 0 && (
        <Empty icon="route">No <code>.kiro/specs/&lt;feature&gt;/tasks.md</code> in this project.</Empty>
      )}

      <div className="space-y-8">
        {res?.specs.map((s) => {
          const done = s.tasks.filter((t) => t.state === 'done').length
          const pct = s.tasks.length ? (done / s.tasks.length) * 100 : 0
          return (
            <article key={s.id} className="border-t border-line pt-5">
              <header className="mb-4 flex flex-wrap items-center gap-x-4 gap-y-2">
                <h3 className="text-[16px] font-semibold">{s.id}</h3>
                <span className="num text-[13px] font-medium text-ink-2">{done}/{s.tasks.length} done</span>
                <span className="h-1.5 w-28 overflow-hidden rounded-full bg-sunken" aria-hidden>
                  <span className="block h-full rounded-full bg-ink transition-[width] duration-500" style={{ width: `${pct}%` }} />
                </span>
                <span className="text-xs text-ink-3">{s.requirement_count} requirements{s.has_design ? ' · has design' : ''}</span>
                <span className="ml-auto flex gap-2">
                  <Button tone="primary" icon="play" disabled={busy} onClick={() => void run(s.id, false)}>
                    {busy ? 'Running…' : 'Run next wave'}
                  </Button>
                  <Button disabled={busy} onClick={() => void run(s.id, true)}>Run all waves</Button>
                </span>
              </header>
              <RouteBoard spec={s} onOpen={openSession} />
            </article>
          )
        })}
      </div>
    </div>
  )
}
