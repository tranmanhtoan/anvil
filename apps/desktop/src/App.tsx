import { useEffect, useMemo, useState } from 'react'
import { type AdapterInfo, type AutonomyTier, type Project, type SessionStatus, api } from './api'
import { Login } from './Login'
import { Palette } from './Palette'
import { Shell } from './Shell'
import { pendingApprovals, retryStream, useStore } from './store'
import { Button, EngineBullet, Field, Icon, type IconName, Kbd, ago, selectClass, shortId, statusLabel } from './ui'
import { Connections } from './views/Connections'
import { Device } from './views/Device'
import { Fleet } from './views/Fleet'
import { Inbox } from './views/Inbox'
import { Knowledge } from './views/Knowledge'
import { More } from './views/More'
import { Specs } from './views/Specs'
import { Team } from './views/Team'
import { Thread } from './views/Thread'

const TIERS: { id: AutonomyTier; label: string }[] = [
  { id: 'read_only', label: 'Read only' },
  { id: 'low', label: 'Low: ask for every change' },
  { id: 'medium', label: 'Medium: edits are allowed' },
  { id: 'high', label: 'High: commands too' },
]

const isMac = typeof navigator !== 'undefined' && /mac|iphone|ipad/i.test(navigator.platform || navigator.userAgent)
const modKey = isMac ? '⌘' : 'Ctrl '

function useTheme() {
  const [dark, setDark] = useState(() => {
    try {
      const saved = localStorage.getItem('anvil.theme')
      if (saved === 'dark') return true
      if (saved === 'light') return false
    } catch {
      // ignore storage errors
    }
    return typeof window !== 'undefined' && window.matchMedia?.('(prefers-color-scheme: dark)').matches
  })

  useEffect(() => {
    document.documentElement.dataset.theme = dark ? 'dark' : 'light'
    try {
      localStorage.setItem('anvil.theme', dark ? 'dark' : 'light')
    } catch {
      // ignore storage errors
    }
  }, [dark])

  return [dark, () => setDark((d) => !d)] as const
}

function statusDotClass(s: SessionStatus): string {
  switch (s) {
    case 'running':
      return 'bg-accent station-running'
    case 'done':
      return 'bg-ok'
    case 'needs_attention':
      return 'bg-warn'
    case 'failed':
      return 'bg-bad'
    default:
      return 'bg-line-strong'
  }
}

function formatError(raw: string): string {
  if (raw === 'Load failed' || raw === 'Failed to fetch') {
    return "Couldn't reach the local Anvil daemon. Check that it is running and retry."
  }
  return raw
}

/** One project in the sidebar: select, rename and remove. Removing never touches the folder. */
function ProjectRow({ project: p, current }: { project: Project; current: boolean }) {
  const { setProject, setError } = useStore()
  const [mode, setMode] = useState<'view' | 'rename' | 'remove'>('view')
  const [name, setName] = useState(p.name)
  const [path, setPath] = useState(p.root_path)

  const rename = async () => {
    try {
      const u = await api.updateProject(p.id, { name, root_path: path })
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
        <form
          className="rise space-y-1.5 rounded-lg bg-canvas p-2 ring-1 ring-line"
          onSubmit={(e) => {
            e.preventDefault()
            void rename()
          }}
          onKeyDown={(e) => e.key === 'Escape' && setMode('view')}
        >
          <Field label="Name">
            <input
              autoFocus
              aria-label="Project name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              className="w-full rounded-md border border-line-strong bg-surface px-2 py-1 text-[13px] text-ink"
            />
          </Field>
          <Field label="Folder">
            <input
              aria-label="Project folder"
              value={path}
              onChange={(e) => setPath(e.target.value)}
              spellCheck={false}
              className="mono w-full rounded-md border border-line-strong bg-surface px-2 py-1 text-[12px] text-ink"
            />
          </Field>
          <div className="flex items-center gap-1.5">
            <Button tone="primary" size="sm" type="submit" disabled={!name.trim() || !path.trim()}>
              Save
            </Button>
            <Button tone="quiet" size="sm" type="button" onClick={() => setMode('view')}>
              Cancel
            </Button>
          </div>
        </form>
      </li>
    )
  }

  if (mode === 'remove') {
    return (
      <li className="rise space-y-2 rounded-lg border border-line bg-canvas p-2.5">
        <p className="text-xs leading-relaxed text-ink-2">
          Remove “{p.name}” from Anvil? Its sessions and sandbox copies are deleted. Your folder stays as it is.
        </p>
        <div className="flex gap-1.5">
          <Button tone="danger" size="sm" onClick={() => void remove()}>
            Remove
          </Button>
          <Button tone="quiet" size="sm" onClick={() => setMode('view')}>
            Keep
          </Button>
        </div>
      </li>
    )
  }

  return (
    <li
      className={`group relative flex items-center rounded-lg transition-colors duration-150 ${
        current ? 'bg-sunken text-ink' : 'text-ink-2 hover:bg-canvas hover:text-ink'
      }`}
    >
      {current && <span aria-hidden className="absolute left-0.5 h-4 w-0.5 rounded-full bg-accent" />}
      <button
        onClick={() => setProject(p.id)}
        aria-current={current ? 'true' : undefined}
        title={p.root_path}
        className={`flex min-w-0 flex-1 items-center gap-2 py-1.5 pl-2.5 pr-1 text-left text-[13px] ${
          current ? 'font-semibold text-ink' : 'font-normal'
        }`}
      >
        <Icon name="folder" size={14} className={current ? 'text-accent' : 'text-ink-3'} />
        <span className="truncate">{p.name}</span>
      </button>
      <div className="flex shrink-0 items-center pr-1 opacity-0 transition-opacity duration-150 focus-within:opacity-100 group-hover:opacity-100">
        <button
          aria-label={`Rename ${p.name}`}
          title="Rename"
          onClick={() => {
            setName(p.name)
            setMode('rename')
          }}
          className="rounded p-1 text-ink-3 transition-colors hover:bg-surface hover:text-ink"
        >
          <Icon name="edit" size={13} />
        </button>
        <button
          aria-label={`Remove ${p.name}`}
          title="Remove from Anvil"
          onClick={() => setMode('remove')}
          className="rounded p-1 text-ink-3 transition-colors hover:bg-bad-soft hover:text-bad"
        >
          <Icon name="trash" size={13} />
        </button>
      </div>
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
      <section className="space-y-1">
        <div className="flex items-center justify-between px-1.5">
          <h2 className="text-[11px] font-semibold uppercase tracking-wider text-ink-3">Projects</h2>
          <button
            aria-label="Add project"
            title="Add project"
            onClick={() => setOpen(true)}
            className="rounded-md p-1 text-ink-3 transition-colors hover:bg-sunken hover:text-ink"
          >
            <Icon name="plus" size={14} />
          </button>
        </div>
        <ul className="space-y-0.5">
          {projects.map((p) => (
            <ProjectRow key={p.id} project={p} current={p.id === projectId} />
          ))}
        </ul>
      </section>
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
      className="rise space-y-2.5 rounded-xl border border-line bg-canvas p-3"
      onSubmit={(e) => {
        e.preventDefault()
        void add()
      }}
    >
      <Field label={forced ? 'Add your first project' : 'Project folder'}>
        <input
          autoFocus={!forced}
          value={path}
          onChange={(e) => setPath(e.target.value)}
          placeholder="/Users/you/dev/my-app"
          spellCheck={false}
          className={`${selectClass} mono`}
        />
      </Field>
      <p className="text-[11.5px] leading-relaxed text-ink-3">
        A folder inside a git repository. Agents work in a copy; your folder stays untouched until you apply.
      </p>
      <div className="flex gap-1.5">
        <Button tone="primary" size="sm" type="submit" disabled={!path.trim() || busy}>
          {busy ? 'Adding…' : 'Add project'}
        </Button>
        {!forced && (
          <Button tone="quiet" size="sm" type="button" onClick={() => setOpen(false)}>
            Cancel
          </Button>
        )}
      </div>
    </form>
  )
}

function NewSession({ open, setOpen }: { open: boolean; setOpen: (v: boolean) => void }) {
  const { projects, projectId, openSession, setError } = useStore()
  const [engines, setEngines] = useState<AdapterInfo[]>([])
  const [engine, setEngine] = useState('mock')
  const [tier, setTier] = useState<AutonomyTier>('medium')

  useEffect(() => {
    if (open && engines.length === 0) void api.adapters().then(setEngines).catch((e: Error) => setError(e.message))
  }, [open, engines.length, setError])

  if (!open) {
    return (
      <Button tone="primary" icon="plus" onClick={() => setOpen(true)} className="w-full">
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
    <div className="rise space-y-2.5 rounded-xl border border-line bg-canvas p-3">
      <Field label="Project">
        <select className={selectClass} value={projectId ?? ''} onChange={(e) => useStore.getState().setProject(e.target.value)}>
          {projects.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Engine">
        <select className={selectClass} value={engine} onChange={(e) => setEngine(e.target.value)}>
          {engines.map((a) => (
            <option key={a.id} value={a.id}>
              {a.id}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Autonomy">
        <select className={selectClass} value={tier} onChange={(e) => setTier(e.target.value as AutonomyTier)}>
          {TIERS.map((t) => (
            <option key={t.id} value={t.id}>
              {t.label}
            </option>
          ))}
        </select>
      </Field>
      <div className="flex gap-1.5 pt-0.5">
        <Button tone="primary" size="sm" disabled={!projectId} onClick={() => void create()}>
          Create
        </Button>
        <Button tone="quiet" size="sm" onClick={() => setOpen(false)}>
          Cancel
        </Button>
      </div>
    </div>
  )
}

export function App() {
  const store = useStore()
  const { view, setView, projects, projectId, sessions, selectedSessionId, openSession, connection, error, setError, loadApprovals } = store
  const [palette, setPalette] = useState(false)
  const [newSessionOpen, setNewSessionOpen] = useState(false)
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [showAllSessions, setShowAllSessions] = useState(false)
  const [dark, toggleTheme] = useTheme()

  const pending = useMemo(() => pendingApprovals(store).length, [store])
  const allSessions = useMemo(
    () => Object.values(sessions).sort((a, b) => b.created_at.localeCompare(a.created_at)),
    [sessions],
  )
  const projectNames = useMemo(() => Object.fromEntries(projects.map((p) => [p.id, p.name])), [projects])
  const visibleSessions = useMemo(() => {
    if (showAllSessions || !projectId || projects.length <= 1) return allSessions
    return allSessions.filter((s) => s.project_id === projectId)
  }, [allSessions, projectId, projects.length, showAllSessions])

  useEffect(() => {
    void useStore.getState().loadScope()
    const disconnect = useStore.getState().connect()
    return disconnect
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setPalette((p) => !p)
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'b') {
        e.preventDefault()
        setSidebarOpen((s) => !s)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const commands = useMemo(
    () => [
      { id: 'inbox', label: 'Go to Inbox', run: () => setView('inbox') },
      { id: 'specs', label: 'Go to Specs', run: () => setView('specs') },
      { id: 'connections', label: 'Go to Connections', run: () => setView('connections') },
      { id: 'knowledge', label: 'Go to Knowledge', run: () => setView('knowledge') },
      { id: 'team', label: 'Go to Team', run: () => setView('team') },
      { id: 'fleet', label: 'Go to Fleet', run: () => setView('fleet') },
      {
        id: 'new-session',
        label: 'New session',
        run: () => {
          setSidebarOpen(true)
          setNewSessionOpen(true)
        },
      },
      { id: 'theme', label: dark ? 'Switch to light theme' : 'Switch to dark theme', run: toggleTheme },
      ...allSessions.map((s) => ({
        id: s.id,
        label: `Session ${s.engine_id} · ${shortId(s.id)} (${statusLabel(s.status)})`,
        run: () => openSession(s.id),
      })),
    ],
    [allSessions, dark, openSession, setView, toggleTheme],
  )

  const nav = (v: typeof view, label: string, icon: IconName, count?: number) => {
    const active = view === v
    return (
      <button
        onClick={() => setView(v)}
        aria-current={active ? 'page' : undefined}
        className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left text-[13.5px] transition-colors duration-150 ${
          active ? 'bg-sunken font-semibold text-ink' : 'font-medium text-ink-2 hover:bg-canvas hover:text-ink'
        }`}
      >
        <Icon name={icon} size={16} className={active ? 'text-ink' : 'text-ink-3'} />
        {label}
        {count ? (
          <span className="num ml-auto rounded-full bg-warn-soft px-1.5 text-[11px] font-semibold leading-5 text-warn">
            {count}
          </span>
        ) : null}
      </button>
    )
  }

  const live = connection === 'open'
  const startNewSession = () => {
    setSidebarOpen(true)
    setNewSessionOpen(true)
  }

  if (store.needsLogin) return <Login />
  return (
    <Shell
      sidebar={sidebarOpen && (
        <aside className="flex w-64 shrink-0 flex-col gap-3.5 border-r border-line bg-surface px-3 pb-3 pt-3.5">
          {/* Header: Brand + Live pill + Theme & Collapse controls */}
          <div className="flex items-center gap-2 px-1">
            <span className="grid h-6 w-6 place-items-center rounded-md bg-ink text-surface">
              <Icon name="anvil" size={14} />
            </span>
            <span className="text-[15px] font-bold tracking-tight">Anvil</span>
            <span
              title={`stream ${connection}`}
              className={`ml-1 inline-flex items-center gap-1 rounded-full px-1.5 py-0.5 text-[11px] font-medium ${
                live ? 'bg-ok-soft text-ok' : connection === 'connecting' ? 'bg-warn-soft text-warn' : 'bg-bad-soft text-bad'
              }`}
            >
              <span className={`h-1.5 w-1.5 rounded-full ${live ? 'bg-ok' : connection === 'connecting' ? 'bg-warn' : 'bg-bad'}`} />
              {live ? 'Live' : connection === 'connecting' ? 'Syncing' : 'Offline'}
            </span>
            <div className="ml-auto flex items-center gap-0.5">
              <button
                aria-label={dark ? 'Switch to light theme' : 'Switch to dark theme'}
                title={dark ? 'Light theme' : 'Dark theme'}
                onClick={toggleTheme}
                className="rounded-md p-1 text-ink-3 transition-colors hover:bg-sunken hover:text-ink"
              >
                <Icon name={dark ? 'sun' : 'moon'} size={15} />
              </button>
              <button
                aria-label="Hide sidebar"
                title={`Hide sidebar (${modKey}B)`}
                onClick={() => setSidebarOpen(false)}
                className="rounded-md p-1 text-ink-3 transition-colors hover:bg-sunken hover:text-ink"
              >
                <Icon name="sidebar" size={15} />
              </button>
            </div>
          </div>

          {/* Interactive Command Palette trigger */}
          <button
            onClick={() => setPalette(true)}
            className="flex w-full items-center gap-2 rounded-lg border border-line bg-canvas px-2.5 py-1.5 text-left text-[12.5px] text-ink-3 transition-colors hover:border-line-strong hover:text-ink-2"
          >
            <Icon name="search" size={14} />
            <span className="flex-1 truncate">Jump to…</span>
            <Kbd>{modKey}K</Kbd>
          </button>

          <nav className="space-y-0.5" aria-label="Main">
            {nav('inbox', 'Inbox', 'inbox', pending)}
            {nav('specs', 'Specs', 'route')}
            {nav('knowledge', 'Knowledge', 'search')}
            {nav('team', 'Team', 'route')}
            {nav('fleet', 'Fleet', 'anvil')}
            {nav('device', 'Device', 'wrench')}
            {nav('connections', 'Connections', 'wrench')}
          </nav>

          <div className="h-px bg-line" />

          <AddProject />

          <NewSession open={newSessionOpen} setOpen={setNewSessionOpen} />

          {/* Sessions list */}
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="mb-1.5 flex items-center justify-between px-1.5">
              <div className="flex items-center gap-1.5">
                <h2 className="text-[11px] font-semibold uppercase tracking-wider text-ink-3">Sessions</h2>
                {visibleSessions.length > 0 && (
                  <span className="num rounded-full bg-sunken px-1.5 text-[10.5px] font-medium text-ink-3">
                    {visibleSessions.length}
                  </span>
                )}
              </div>
              {projects.length > 1 && allSessions.length > 0 && (
                <button
                  onClick={() => setShowAllSessions((v) => !v)}
                  className="rounded px-1.5 py-0.5 text-[11px] font-medium text-ink-3 transition-colors hover:bg-sunken hover:text-ink"
                >
                  {showAllSessions ? 'This project' : 'All'}
                </button>
              )}
            </div>
            <ul className="-mx-1 space-y-0.5 overflow-auto px-1">
              {visibleSessions.length === 0 && (
                <li className="px-2 py-3 text-xs text-ink-3">
                  {allSessions.length > 0 ? 'No sessions in this project.' : 'No sessions yet.'}
                </li>
              )}
              {visibleSessions.map((s) => {
                const active = view === 'thread' && selectedSessionId === s.id
                const projLabel = showAllSessions ? projectNames[s.project_id] : undefined
                return (
                  <li key={s.id}>
                    <button
                      onClick={() => openSession(s.id)}
                      aria-current={active ? 'true' : undefined}
                      className={`flex w-full items-center gap-2.5 rounded-lg px-2 py-1.5 text-left transition-colors duration-150 ${
                        active ? 'bg-sunken text-ink' : 'hover:bg-canvas'
                      }`}
                    >
                      <EngineBullet engine={s.engine_id} size={22} />
                      <span className="min-w-0 flex-1">
                        <span className="flex items-center justify-between gap-1.5">
                          <span className="truncate text-[13px] font-medium leading-tight text-ink">{s.engine_id}</span>
                          <span className="num shrink-0 text-[11px] text-ink-3">{ago(s.created_at)}</span>
                        </span>
                        <span className="mt-0.5 flex items-center gap-1.5 truncate text-[11.5px] leading-tight text-ink-3">
                          <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusDotClass(s.status)}`} />
                          <span className="truncate">{statusLabel(s.status)}</span>
                          <span aria-hidden>·</span>
                          <span className="mono text-[11px]">{shortId(s.id)}</span>
                          {projLabel && (
                            <>
                              <span aria-hidden>·</span>
                              <span className="truncate">{projLabel}</span>
                            </>
                          )}
                        </span>
                      </span>
                      {(s.status === 'needs_attention' || s.status === 'failed') && (
                        <Icon name="alert" size={14} className={s.status === 'failed' ? 'text-bad' : 'text-warn'} />
                      )}
                    </button>
                  </li>
                )
              })}
            </ul>
          </div>
        </aside>
      )}
    >
      <main className="relative min-w-0 flex-1 overflow-auto">
        {!sidebarOpen && (
          <button
            aria-label="Show sidebar"
            title={`Show sidebar (${modKey}B)`}
            onClick={() => setSidebarOpen(true)}
            className="fixed left-3 top-3 z-20 rounded-lg border border-line bg-surface p-1.5 text-ink-2 shadow-card transition-colors hover:bg-sunken hover:text-ink"
          >
            <Icon name="sidebar" size={16} />
          </button>
        )}
        {view === 'inbox' && <Inbox onStartSession={startNewSession} onOpenPalette={() => setPalette(true)} />}
        {view === 'specs' && <Specs />}
        {view === 'connections' && <Connections />}
        {view === 'thread' && <Thread />}
        {view === 'knowledge' && <Knowledge />}
        {view === 'team' && <Team />}
        {view === 'device' && <Device />}
        {view === 'fleet' && <Fleet />}
        {view === 'more' && <More />}
        {error && (
          <div
            role="alert"
            className="rise fixed bottom-5 right-5 z-30 flex max-w-md items-center gap-2.5 rounded-xl border border-bad/30 bg-surface px-3.5 py-2.5 text-[13px] shadow-pop"
          >
            <Icon name="alert" size={16} className="shrink-0 text-bad" />
            <span className="min-w-0 flex-1 text-ink">{formatError(error)}</span>
            <button
              className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-xs font-medium text-ink-2 transition-colors hover:bg-sunken hover:text-ink"
              onClick={() => {
                setError(null)
                retryStream()
                void loadApprovals()
              }}
            >
              <Icon name="refresh" size={13} />
              Retry
            </button>
            <button
              className="shrink-0 rounded-md px-2 py-1 text-xs font-medium text-ink-3 transition-colors hover:bg-sunken hover:text-ink"
              onClick={() => setError(null)}
            >
              Dismiss
            </button>
          </div>
        )}
      </main>
      {palette && <Palette commands={commands} onClose={() => setPalette(false)} />}
    </Shell>
  )
}
