import { create } from 'zustand'
import { notifyApproval } from './tauri'
import { type Approval, type Frame, type Project, type Session, type SessionEvent, api, streamUrl } from './api'

export type View = 'inbox' | 'specs' | 'thread' | 'connections'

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
}))
