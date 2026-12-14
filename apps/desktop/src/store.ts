import { create } from 'zustand'
import { notifyApproval } from './tauri'
import {
  type Approval, type FleetInstance, type FleetStatus, type Frame, type NewFleetInstance, type Project, type Session,
  type SessionEvent, type TokenScope, ApiError, api, streamUrl,
} from './api'

export type View = 'inbox' | 'specs' | 'thread' | 'connections' | 'knowledge' | 'team' | 'device' | 'fleet' | 'more'

/** The part of the state that SSE frames change; kept pure so it can be unit-tested. */
export interface Data {
  projects: Project[]
  sessions: Record<string, Session>
  approvals: Record<string, Approval>
  events: Record<string, SessionEvent[]>
}

export const emptyData = (): Data => ({ projects: [], sessions: {}, approvals: {}, events: {} })

const byId = <T extends { id: string }>(items: T[]): Record<string, T> =>
  Object.fromEntries(items.map((i) => [i.id, i]))

/** Inserts keeping `seq` order and dropping duplicates (a frame can race the history fetch). */
export function mergeEvents(existing: SessionEvent[] = [], incoming: SessionEvent[]): SessionEvent[] {
  const bySeq = new Map(existing.map((e) => [e.seq, e]))
  for (const e of incoming) bySeq.set(e.seq, e)
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq)
}

export function applyFrame(d: Data, f: Frame): Data {
  switch (f.type) {
    case 'STATE_SNAPSHOT':
      return { ...d, projects: f.projects, sessions: byId(f.sessions) }
    case 'SESSION_CREATED':
      return { ...d, sessions: { ...d.sessions, [f.session.id]: f.session } }
    case 'SESSION_EVENT':
      return { ...d, events: { ...d.events, [f.event.session_id]: mergeEvents(d.events[f.event.session_id], [f.event]) } }
    case 'SESSION_STATUS_CHANGED': {
      const s = d.sessions[f.session_id]
      return s ? { ...d, sessions: { ...d.sessions, [s.id]: { ...s, status: f.status } } } : d
    }
    case 'APPROVAL_REQUESTED':
    case 'APPROVAL_RESOLVED':
      return { ...d, approvals: { ...d.approvals, [f.approval.id]: f.approval } }
    default:
      return d
  }
}

/** Oldest first: the call that has waited longest is at the top. */
export const pendingApprovals = (d: Data): Approval[] =>
  Object.values(d.approvals)
    .filter((a) => a.status === 'pending')
    .sort((a, b) => a.created_at.localeCompare(b.created_at))

export const attentionSessions = (d: Data): Session[] =>
  Object.values(d.sessions).filter((s) => s.status === 'needs_attention' || s.status === 'failed')

/** Remote instances and their last status. Never holds an instance token. */
export interface FleetState {
  instances: FleetInstance[]
  statuses: Record<string, FleetStatus>
  selected: string | null
}

export const emptyFleet = (): FleetState => ({ instances: [], statuses: {}, selected: null })

export type FleetAction =
  | { type: 'loaded'; instances: FleetInstance[] }
  | { type: 'added'; instance: FleetInstance }
  | { type: 'removed'; id: string }
  | { type: 'status'; id: string; status: FleetStatus }
  | { type: 'select'; id: string | null }

export function fleetReducer(f: FleetState, a: FleetAction): FleetState {
  switch (a.type) {
    case 'loaded': {
      const ids = new Set(a.instances.map((i) => i.id))
      const statuses = Object.fromEntries(Object.entries(f.statuses).filter(([id]) => ids.has(id)))
      return { instances: a.instances, statuses, selected: f.selected && ids.has(f.selected) ? f.selected : null }
    }
    case 'added':
      return { ...f, instances: [...f.instances.filter((i) => i.id !== a.instance.id), a.instance] }
    case 'removed': {
      const { [a.id]: _gone, ...statuses } = f.statuses
      return { instances: f.instances.filter((i) => i.id !== a.id), statuses, selected: f.selected === a.id ? null : f.selected }
    }
    case 'status':
      return { ...f, statuses: { ...f.statuses, [a.id]: a.status } }
    case 'select':
      return { ...f, selected: a.id }
  }
}

interface UiState extends Data {
  connection: 'connecting' | 'open' | 'closed'
  view: View
  selectedSessionId: string | null
  projectId: string | null
  error: string | null
  /** Text to pre-fill in a session's prompt box (e.g. the handoff after a fork). */
  drafts: Record<string, string>
  setView: (v: View) => void
  openSession: (id: string) => void
  setProject: (id: string) => void
  setError: (e: string | null) => void
  connect: () => () => void
  loadEvents: (sessionId: string) => Promise<void>
  loadApprovals: () => Promise<void>
  resolve: (id: string, approve: boolean, remember?: boolean) => Promise<void>
  /** `null` until known; `viewer` disables every write control. */
  scope: TokenScope | null
  /** True when the daemon refused the token (show the login screen). */
  needsLogin: boolean
  loadScope: () => Promise<void>
  fleet: FleetState
  fleetDispatch: (a: FleetAction) => void
  loadFleet: () => Promise<void>
  /** Sends the token to the local daemon once; only the returned id, name and URL are kept. */
  addFleetInstance: (req: NewFleetInstance) => Promise<boolean>
  removeFleetInstance: (id: string) => Promise<void>
  refreshFleetStatus: (id: string) => Promise<void>
}

/** Re-opens the live stream, which also reloads projects and sessions. Set by `connect`. */
export let retryStream: () => void = () => {}

export const useStore = create<UiState>((set, get) => ({
  ...emptyData(),
  connection: 'connecting',
  view: 'inbox',
  selectedSessionId: null,
  projectId: null,
  error: null,
  drafts: {},
  scope: null,
  needsLogin: false,
  fleet: emptyFleet(),
  setView: (view) => set({ view }),
  openSession: (id) => {
    set({ selectedSessionId: id, view: 'thread' })
    void get().loadEvents(id)
  },
  setProject: (projectId) => set({ projectId }),
  setError: (error) => set({ error }),

  connect: () => {
    let es: EventSource
    let timer: ReturnType<typeof setTimeout> | undefined
    let stopped = false
    const open = () => {
      es = new EventSource(streamUrl())
      wire(es)
    }
    const reopen = () => {
      clearTimeout(timer)
      es.close()
      set({ connection: 'connecting', error: null })
      open()
    }
    retryStream = reopen
    const wire = (es: EventSource) => {
      es.onopen = () => {
        set({ connection: 'open' })
        void get().loadApprovals()
        const sid = get().selectedSessionId
        if (sid) void get().loadEvents(sid)
    }
    es.onerror = () => {
      const closed = es.readyState === EventSource.CLOSED
      set({ connection: closed ? 'closed' : 'connecting' })
      // The browser gives up on a closed stream (daemon not up yet, or restarted): try again.
      if (closed && !stopped) timer = setTimeout(reopen, 2000)
    }
    es.onmessage = (m) => {
      let frame: Frame
      try {
        frame = JSON.parse(m.data as string) as Frame
      } catch {
        return
      }
      if (frame.type === 'APPROVAL_REQUESTED') void notifyApproval(frame.approval)
      set((s) => {
        const next = applyFrame(s, frame)
        const projectId = s.projectId ?? next.projects[0]?.id ?? null
        return { ...next, projectId }
      })
    }
    }
    open()
    return () => {
      stopped = true
      clearTimeout(timer)
      es.close()
    }
  },

  loadEvents: async (sessionId) => {
    try {
      const events = await api.events(sessionId)
      set((s) => ({ events: { ...s.events, [sessionId]: mergeEvents(s.events[sessionId], events) } }))
    } catch (e) {
      set({ error: (e as Error).message })
    }
  },

  loadApprovals: async () => {
    try {
      const list = await api.approvals()
      set((s) => ({ approvals: { ...s.approvals, ...byId(list) } }))
    } catch (e) {
      set({ error: (e as Error).message })
    }
  },

  resolve: async (id, approve, remember = false) => {
    try {
      const a = await api.resolveApproval(id, approve, remember)
      set((s) => ({ approvals: { ...s.approvals, [a.id]: a } }))
    } catch (e) {
      set({ error: (e as Error).message })
      void get().loadApprovals()
    }
  },
  loadScope: async () => {
    try {
      const { scope } = await api.whoami()
      set({ scope, needsLogin: false })
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) set({ scope: null, needsLogin: true })
    }
  },
  fleetDispatch: (a) => set((s) => ({ fleet: fleetReducer(s.fleet, a) })),
  loadFleet: async () => {
    try {
      get().fleetDispatch({ type: 'loaded', instances: await api.fleetInstances() })
    } catch (e) {
      set({ error: (e as Error).message })
    }
  },
  addFleetInstance: async (req) => {
    try {
      const made = await api.fleetAdd(req)
      const instance: FleetInstance = {
        id: made.id,
        name: made.name,
        base_url: made.base_url,
        allow_plain_http: req.allow_plain_http ?? false,
        created_at: Math.floor(Date.now() / 1000),
      }
      get().fleetDispatch({ type: 'added', instance })
      return true
    } catch (e) {
      set({ error: (e as Error).message })
      return false
    }
  },
  removeFleetInstance: async (id) => {
    try {
      await api.fleetRemove(id)
      get().fleetDispatch({ type: 'removed', id })
    } catch (e) {
      set({ error: (e as Error).message })
    }
  },
  refreshFleetStatus: async (id) => {
    try {
      get().fleetDispatch({ type: 'status', id, status: await api.fleetStatus(id) })
    } catch (e) {
      set({ error: (e as Error).message })
    }
  },
}))
