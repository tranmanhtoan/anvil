import { useCallback, useEffect, useRef, useState } from 'react'
import { type AdapterInfo, type AutonomyTier, type SpecView, type SpecsResponse, api } from '../api'
import { useStore } from '../store'
import { Badge, Button, Empty, taskTone } from '../ui'

function WaveBoard({ spec, onOpen }: { spec: SpecView; onOpen: (sessionId: string) => void }) {
  const waves = Array.from({ length: spec.wave_count }, (_, i) => spec.tasks.filter((t) => t.wave === i))
  const done = spec.tasks.filter((t) => t.state === 'done').length
  return (
    <section className="rounded border border-slate-700/60 bg-slate-800/20 p-3">
      <h3 className="mb-2 flex items-center gap-2 font-medium">
        {spec.id}
        <Badge tone={done === spec.tasks.length ? 'good' : 'neutral'}>{done}/{spec.tasks.length} done</Badge>
        <span className="text-xs font-normal text-slate-500">{spec.requirement_count} requirements{spec.has_design ? ' · design' : ''}</span>
      </h3>
      <div className="flex gap-3 overflow-x-auto pb-1">
        {waves.map((tasks, i) => (
          <div key={i} className="min-w-56 flex-1 space-y-2">
            <div className="text-[11px] uppercase tracking-wide text-slate-500">Wave {i + 1}</div>
            {tasks.map((t) => (
              <div key={t.key} className="rounded border border-slate-700/60 bg-slate-900/60 p-2">
                <div className="flex items-center gap-1.5">
                  <span className="font-mono text-xs text-slate-400">{t.key}</span>
                  <Badge tone={taskTone(t.state)}>{t.state === 'blocked' ? 'failed' : t.state}</Badge>
                  {t.session_id && (
                    <button className="ml-auto text-[11px] text-sky-400 hover:underline" onClick={() => onOpen(t.session_id!)}>session</button>
                  )}
                </div>
                <div className="mt-1 text-xs">{t.title}</div>
                {t.depends_on.length > 0 && <div className="mt-1 text-[11px] text-slate-500">after {t.depends_on.join(', ')}</div>}
              </div>
            ))}
          </div>
        ))}
      </div>
    </section>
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

  if (projects.length === 0) return <Empty>No project yet. Run <code>anvil ask</code> or <code>anvil spec list</code> in a git folder to register one.</Empty>

  return (
    <div className="space-y-4 p-6">
      <div className="flex flex-wrap items-center gap-2">
        <select value={projectId ?? ''} onChange={(e) => setProject(e.target.value)} className="rounded border border-slate-700 bg-slate-900 px-2 py-1">
          {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
        <label className="text-xs text-slate-500">engine</label>
        <select value={engine} onChange={(e) => setEngine(e.target.value)} className="rounded border border-slate-700 bg-slate-900 px-2 py-1">
          {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
        </select>
        <label className="text-xs text-slate-500">autonomy</label>
        <select value={tier} onChange={(e) => setTier(e.target.value as AutonomyTier)} className="rounded border border-slate-700 bg-slate-900 px-2 py-1">
          {(['read_only', 'low', 'medium', 'high'] as const).map((t) => <option key={t} value={t}>{t.replace('_', ' ')}</option>)}
        </select>
        <Button onClick={() => void scan()} disabled={busy}>Rescan</Button>
      </div>
      {note && <div className="text-xs text-slate-400">{note}</div>}
      {res?.issues.map((i) => (
        <div key={i.spec_id} className="rounded border border-red-500/40 bg-red-500/10 px-3 py-2 text-red-300">{i.spec_id}: {i.message}</div>
      ))}
      {res && res.specs.length === 0 && res.issues.length === 0 && <Empty>No <code>.kiro/specs/&lt;feature&gt;/tasks.md</code> in this project.</Empty>}
      {res?.specs.map((s) => (
        <div key={s.id} className="space-y-2">
          <WaveBoard spec={s} onOpen={openSession} />
          <div className="flex gap-2">
            <Button tone="primary" disabled={busy} onClick={() => void run(s.id, false)}>{busy ? 'Running…' : 'Run next wave'}</Button>
            <Button disabled={busy} onClick={() => void run(s.id, true)}>Run all waves</Button>
          </div>
        </div>
      ))}
    </div>
  )
}
