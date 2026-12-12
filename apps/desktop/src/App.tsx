import { useEffect, useMemo, useState } from 'react'
import { type AdapterInfo, type AutonomyTier, type Project, api } from './api'
import { Palette } from './Palette'
import { pendingApprovals, useStore } from './store'
import { Button, EngineBullet, Field, Icon, type IconName, Kbd, selectClass, statusLabel } from './ui'
import { Inbox } from './views/Inbox'
import { Specs } from './views/Specs'
import { Thread } from './views/Thread'

const TIERS: { id: AutonomyTier; label: string }[] = [
  { id: 'read_only', label: 'Read only' },
  { id: 'low', label: 'Low: ask for every change' },
  { id: 'medium', label: 'Medium: edits are allowed' },
  { id: 'high', label: 'High: commands too' },
]

/** One project in the sidebar: select, rename and remove. Removing never touches the folder. */
function ProjectRow({ project: p, current }: { project: Project; current: boolean }) {
  const { setProject, setError } = useStore()
  const [mode, setMode] = useState<'view' | 'rename' | 'remove'>('view')
  const [name, setName] = useState(p.name)
  const rename = async () => {
    try {
      const u = await api.renameProject(p.id, name)
      useStore.setState((s) => ({ projects: s.projects.map((x) => (x.id === u.id ? u : x)) }))
      setMode('view')
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const remove = async () => {
    try {
      await api.deleteProject(p.id)
      useStore.setState((s) => {
        const projects = s.projects.filter((x) => x.id !== p.id)
        const sessions = Object.fromEntries(Object.entries(s.sessions).filter(([, v]) => v.project_id !== p.id))
        const gone = s.selectedSessionId !== null && !(s.selectedSessionId in sessions)
        return {
          projects,
          sessions,
          projectId: s.projectId === p.id ? (projects[0]?.id ?? null) : s.projectId,
          selectedSessionId: gone ? null : s.selectedSessionId,
        }
      })
    } catch (e) {
      setError((e as Error).message)
      setMode('view')
    }
  }
  if (mode === 'rename') {
    return (
      <li>
        <form className="flex gap-1" onSubmit={(e) => { e.preventDefault(); void rename() }}>
          <input
            autoFocus
            aria-label="Project name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === 'Escape' && setMode('view')}
            className={`${selectClass} min-w-0 flex-1`}
          />
          <Button tone="primary" type="submit" disabled={!name.trim()}>Save</Button>
        </form>
      </li>
    )
  }
  if (mode === 'remove') {
    return (
      <li className="space-y-1.5 rounded-md border border-line bg-canvas p-2">
        <p className="text-xs text-ink-2">
          Remove “{p.name}” from Anvil? Its sessions and sandbox copies are deleted. Your folder stays as it is.
        </p>
        <div className="flex gap-2">
          <Button tone="danger" onClick={() => void remove()}>Remove</Button>
          <Button tone="quiet" onClick={() => setMode('view')}>Keep</Button>
        </div>
      </li>
    )
  }
  return (
    <li className="group flex items-center rounded-md hover:bg-sunken">
      <button
        onClick={() => setProject(p.id)}
        aria-current={current ? 'true' : undefined}
        title={p.root_path}
        className={`flex min-w-0 flex-1 items-center gap-2 px-2.5 py-1.5 text-left text-[13px] ${current ? 'font-semibold text-ink' : 'text-ink-2'}`}
      >
        <Icon name="folder" size={15} />
        <span className="truncate">{p.name}</span>
      </button>
      <button aria-label={`Rename ${p.name}`} title="Rename" onClick={() => { setName(p.name); setMode('rename') }} className="p-1.5 text-ink-3 hover:text-ink">
        <Icon name="edit" size={14} />
      </button>
      <button aria-label={`Remove ${p.name}`} title="Remove from Anvil" onClick={() => setMode('remove')} className="p-1.5 text-ink-3 hover:text-bad">
        <Icon name="trash" size={14} />
      </button>
    </li>
  )
}
/** Registers a git project by folder path. Shown prominently until the first one exists. */
function AddProject() {
  const { projects, projectId, setError } = useStore()
  const [open, setOpen] = useState(false)
  const [path, setPath] = useState('')
  const [busy, setBusy] = useState(false)
  const forced = projects.length === 0

  if (!forced && !open) {
    return (
      <div className="space-y-1">
        <h2 className="px-1 text-xs font-semibold text-ink-3">Projects</h2>
        <ul className="space-y-0.5">
          {projects.map((p) => (
            <ProjectRow key={p.id} project={p} current={p.id === projectId} />
          ))}
        </ul>
        <Button tone="quiet" icon="plus" onClick={() => setOpen(true)} className="w-full justify-start text-ink-2">
          Add project
        </Button>
      </div>
    )
  }

  const add = async () => {
    if (!path.trim() || busy) return
    setBusy(true)
    try {
      const p = await api.openProject(path)
      useStore.setState((s) => ({
        projects: s.projects.some((x) => x.id === p.id) ? s.projects : [...s.projects, p],
        projectId: p.id,
      }))
      setPath('')
      setOpen(false)
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <form
      className="rise space-y-2.5 rounded-lg border border-line bg-canvas p-3"
      onSubmit={(e) => { e.preventDefault(); void add() }}
    >
      <Field label={forced ? 'Add your first project' : 'Project folder'}>
        <input
          value={path}
          onChange={(e) => setPath(e.target.value)}
          placeholder="/Users/you/dev/my-app"
          spellCheck={false}
          className={`${selectClass} mono`}
        />
      </Field>
      <p className="text-xs text-ink-3">A folder inside a git repository. Agents work in a copy; your folder stays untouched until you apply.</p>
      <div className="flex gap-2">
        <Button tone="primary" type="submit" disabled={!path.trim() || busy}>{busy ? 'Adding…' : 'Add project'}</Button>
        {!forced && <Button tone="quiet" type="button" onClick={() => setOpen(false)}>Cancel</Button>}
      </div>
    </form>
  )
}

function NewSession() {
  const { projects, projectId, openSession, setError } = useStore()
  const [open, setOpen] = useState(false)
  const [engines, setEngines] = useState<AdapterInfo[]>([])
  const [engine, setEngine] = useState('mock')
  const [tier, setTier] = useState<AutonomyTier>('medium')

  useEffect(() => {
    if (open && engines.length === 0) void api.adapters().then(setEngines).catch((e: Error) => setError(e.message))
  }, [open, engines.length, setError])

  if (!open) {
    return (
      <Button icon="plus" onClick={() => setOpen(true)} className="w-full">
        New session
      </Button>
    )
  }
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
  return (
    <div className="rise space-y-2.5 rounded-lg border border-line bg-canvas p-3">
      <Field label="Project">
        <select className={selectClass} value={projectId ?? ''} onChange={(e) => useStore.getState().setProject(e.target.value)}>
          {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
      </Field>
      <Field label="Engine">
        <select className={selectClass} value={engine} onChange={(e) => setEngine(e.target.value)}>
          {engines.map((a) => <option key={a.id} value={a.id}>{a.id}</option>)}
        </select>
      </Field>
      <Field label="Autonomy">
        <select className={selectClass} value={tier} onChange={(e) => setTier(e.target.value as AutonomyTier)}>
          {TIERS.map((t) => <option key={t.id} value={t.id}>{t.label}</option>)}
        </select>
      </Field>
      <div className="flex gap-2 pt-0.5">
        <Button tone="primary" disabled={!projectId} onClick={() => void create()}>Create</Button>
        <Button tone="quiet" onClick={() => setOpen(false)}>Cancel</Button>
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
        label: `Session ${s.engine_id} ${s.id.slice(0, 8)} (${statusLabel(s.status)})`,
        run: () => openSession(s.id),
      })),
    ],
    [sessionList, setView, openSession],
  )

  const nav = (v: typeof view, label: string, icon: IconName, count?: number) => (
    <button
      onClick={() => setView(v)}
      aria-current={view === v ? 'page' : undefined}
      className={`flex w-full items-center gap-2.5 rounded-md px-2.5 py-2 text-left text-[13.5px] font-medium transition-colors duration-150 ${
        view === v ? 'bg-ink text-white' : 'text-ink-2 hover:bg-sunken hover:text-ink'
      }`}
    >
      <Icon name={icon} size={17} />
      {label}
      {count ? (
        <span className={`num ml-auto rounded-full px-1.5 text-xs font-semibold leading-5 ${view === v ? 'bg-white text-ink' : 'bg-warn-soft text-warn'}`}>
          {count}
        </span>
      ) : null}
    </button>
  )

  const live = connection === 'open'
  return (
    <div className="flex h-full">
      <aside className="flex w-64 shrink-0 flex-col gap-4 border-r border-line bg-surface px-3 pb-3 pt-4">
        <div className="flex items-center gap-2 px-1">
          <span className="grid h-7 w-7 place-items-center rounded-md bg-ink text-white">
            <Icon name="anvil" size={17} />
          </span>
          <span className="text-[16px] font-bold tracking-tight">Anvil</span>
          <span
            title={`stream ${connection}`}
            className={`ml-auto inline-flex items-center gap-1.5 text-xs ${live ? 'text-ok' : connection === 'connecting' ? 'text-warn' : 'text-bad'}`}
          >
            <span className={`h-2 w-2 rounded-full ${live ? 'bg-ok' : connection === 'connecting' ? 'bg-warn' : 'bg-bad'}`} />
            {live ? 'Live' : connection === 'connecting' ? 'Connecting' : 'Offline'}
          </span>
        </div>

        <nav className="space-y-0.5" aria-label="Main">
          {nav('inbox', 'Inbox', 'inbox', pending)}
          {nav('specs', 'Specs', 'route')}
        </nav>

        <AddProject />
        <NewSession />

        <div className="flex min-h-0 flex-1 flex-col">
          <h2 className="mb-1 px-1 text-xs font-semibold text-ink-3">Sessions</h2>
          <ul className="-mx-1 space-y-0.5 overflow-auto px-1">
            {sessionList.length === 0 && <li className="px-1.5 py-2 text-[13px] text-ink-3">No sessions yet.</li>}
            {sessionList.map((s) => {
              const active = view === 'thread' && selectedSessionId === s.id
              return (
                <li key={s.id}>
                  <button
                    onClick={() => openSession(s.id)}
                    aria-current={active ? 'true' : undefined}
                    className={`flex w-full items-center gap-2.5 rounded-md px-1.5 py-1.5 text-left transition-colors duration-150 ${active ? 'bg-sunken' : 'hover:bg-canvas'}`}
                  >
                    <EngineBullet engine={s.engine_id} />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-[13.5px] font-medium leading-tight">{s.engine_id}</span>
                      <span className="num block truncate text-xs leading-tight text-ink-3">
                        {statusLabel(s.status)} · {s.id.slice(0, 6)}
                      </span>
                    </span>
                    {(s.status === 'needs_attention' || s.status === 'failed') && (
                      <Icon name="alert" size={15} className={s.status === 'failed' ? 'text-bad' : 'text-warn'} />
                    )}
                    {s.status === 'running' && <span className="station-running h-2 w-2 rounded-full bg-accent" aria-label="running" />}
                  </button>
                </li>
              )
            })}
          </ul>
        </div>

        <p className="flex items-center gap-1.5 px-1 text-xs text-ink-3">
          <Kbd>Ctrl/⌘ K</Kbd> jump anywhere
        </p>
      </aside>

      <main className="relative min-w-0 flex-1 overflow-auto">
        {view === 'inbox' && <Inbox />}
        {view === 'specs' && <Specs />}
        {view === 'thread' && <Thread />}
        {error && (
          <div
            role="alert"
            className="rise fixed bottom-5 right-5 flex max-w-md items-start gap-2.5 rounded-lg border border-bad/30 bg-surface px-3.5 py-3 text-[13px] shadow-pop"
          >
            <Icon name="alert" size={17} className="mt-px text-bad" />
            <span className="text-ink">{error}</span>
            <button className="ml-2 font-medium text-ink-2 underline underline-offset-2 hover:text-ink" onClick={() => setError(null)}>
              Dismiss
            </button>
          </div>
        )}
      </main>
      {palette && <Palette commands={commands} onClose={() => setPalette(false)} />}
    </div>
  )
}
