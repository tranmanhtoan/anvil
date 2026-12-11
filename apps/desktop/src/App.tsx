import { useEffect, useMemo, useState } from 'react'
import { type AdapterInfo, type AutonomyTier, api } from './api'
import { Palette } from './Palette'
import { pendingApprovals, useStore } from './store'
import { Badge, Button, sessionTone } from './ui'
import { Inbox } from './views/Inbox'
import { Specs } from './views/Specs'
import { Thread } from './views/Thread'

function NewSession() {
  const { projects, projectId, openSession, setError } = useStore()
  const [open, setOpen] = useState(false)
  const [engines, setEngines] = useState<AdapterInfo[]>([])
  const [engine, setEngine] = useState('mock')
  const [tier, setTier] = useState<AutonomyTier>('medium')

  useEffect(() => {
    if (open && engines.length === 0) void api.adapters().then(setEngines).catch((e: Error) => setError(e.message))
  }, [open, engines.length, setError])

  if (!open) return <Button onClick={() => setOpen(true)} className="w-full">New session</Button>
  const create = async () => {
    if (!projectId) return setError('Register a project first (run `anvil ask` in a git folder).')
    try {
      const s = await api.createSession(projectId, engine, tier)
      useStore.setState((st) => ({ sessions: { ...st.sessions, [s.id]: s } }))
      setOpen(false)
      openSession(s.id)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const sel = 'w-full rounded border border-slate-700 bg-slate-900 px-1.5 py-1'
  return (
    <div className="space-y-1.5 rounded border border-slate-700/60 p-2">
      <select className={sel} value={projectId ?? ''} onChange={(e) => useStore.getState().setProject(e.target.value)}>
        {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
      </select>
      <select className={sel} value={engine} onChange={(e) => setEngine(e.target.value)}>
        {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
      </select>
      <select className={sel} value={tier} onChange={(e) => setTier(e.target.value as AutonomyTier)}>
        {(['read_only', 'low', 'medium', 'high'] as const).map((t) => <option key={t} value={t}>{t.replace('_', ' ')}</option>)}
      </select>
      <div className="flex gap-1.5">
        <Button tone="primary" disabled={!projectId} onClick={() => void create()}>Create</Button>
        <Button onClick={() => setOpen(false)}>Cancel</Button>
      </div>
    </div>
  )
}

export function App() {
  const store = useStore()
  const { view, setView, sessions, selectedSessionId, openSession, connection, error, setError } = store
  const [palette, setPalette] = useState(false)
  const pending = useMemo(() => pendingApprovals(store).length, [store])
  const sessionList = useMemo(
    () => Object.values(sessions).sort((a, b) => b.created_at.localeCompare(a.created_at)),
    [sessions],
  )

  useEffect(() => {
    const disconnect = useStore.getState().connect()
    return disconnect
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setPalette((p) => !p)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const commands = useMemo(
    () => [
      { id: 'inbox', label: 'Go to Inbox', run: () => setView('inbox') },
      { id: 'specs', label: 'Go to Specs', run: () => setView('specs') },
      ...sessionList.map((s) => ({
        id: s.id,
        label: `Session ${s.engine_id} ${s.id.slice(0, 8)} (${s.status.replace('_', ' ')})`,
        run: () => openSession(s.id),
      })),
    ],
    [sessionList, setView, openSession],
  )

  const nav = (v: typeof view, label: string, count?: number) => (
    <button
      onClick={() => setView(v)}
      className={`flex w-full items-center rounded px-2 py-1.5 text-left ${view === v ? 'bg-slate-700/60' : 'hover:bg-slate-800'}`}
    >
      {label}
      {count ? <span className="ml-auto"><Badge tone="warn">{count}</Badge></span> : null}
    </button>
  )

  return (
    <div className="flex h-full">
      <aside className="flex w-60 shrink-0 flex-col gap-3 border-r border-slate-700/60 bg-slate-900/50 p-3">
        <div className="flex items-center gap-2 font-semibold">
          Anvil
          <span
            title={`stream ${connection}`}
            className={`ml-auto h-2 w-2 rounded-full ${connection === 'open' ? 'bg-emerald-400' : connection === 'connecting' ? 'bg-amber-400' : 'bg-red-400'}`}
          />
        </div>
        <nav className="space-y-0.5">
          {nav('inbox', 'Inbox', pending)}
          {nav('specs', 'Specs')}
        </nav>
        <NewSession />
        <div className="min-h-0 flex-1 overflow-auto">
          <div className="mb-1 text-[11px] uppercase tracking-wide text-slate-500">Sessions</div>
          <ul className="space-y-0.5">
            {sessionList.map((s) => (
              <li key={s.id}>
                <button
                  onClick={() => openSession(s.id)}
                  className={`flex w-full items-center gap-1.5 rounded px-2 py-1 text-left ${view === 'thread' && selectedSessionId === s.id ? 'bg-slate-700/60' : 'hover:bg-slate-800'}`}
                >
                  <span className="truncate">{s.engine_id}</span>
                  <span className="font-mono text-[11px] text-slate-500">{s.id.slice(0, 6)}</span>
                  <span className="ml-auto"><Badge tone={sessionTone(s.status)}>{s.status.replace('_', ' ')}</Badge></span>
                </button>
              </li>
            ))}
          </ul>
        </div>
        <div className="text-[11px] text-slate-500"><kbd>Ctrl/⌘ K</kbd> to jump anywhere</div>
      </aside>

      <main className="relative min-w-0 flex-1 overflow-auto">
        {view === 'inbox' && <Inbox />}
        {view === 'specs' && <Specs />}
        {view === 'thread' && <Thread />}
        {error && (
          <div role="alert" className="fixed bottom-4 right-4 max-w-md rounded border border-red-500/50 bg-red-950 px-3 py-2 text-red-200">
            {error}
            <button className="ml-3 text-red-400 hover:underline" onClick={() => setError(null)}>dismiss</button>
          </div>
        )}
      </main>
      {palette && <Palette commands={commands} onClose={() => setPalette(false)} />}
    </div>
  )
}
