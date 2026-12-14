import { describe, expect, it } from 'vitest'
import type { Approval, FleetInstance, FleetStatus, Session, SessionEvent } from './api'
import { applyFrame, attentionSessions, emptyData, emptyFleet, fleetReducer, mergeEvents, pendingApprovals, useStore } from './store'
import { MemoryStorage, json, mockFetch } from './testing'

const session = (id: string, status: Session['status'] = 'idle'): Session => ({
  id, project_id: 'p', parent_session_id: null, engine_id: 'mock', worktree_path: '/w',
  autonomy_tier: 'low', status, budget_limit_usd: null, spent_usd: 0, created_at: '2026-01-01T00:00:00Z',
})
const event = (seq: number, session_id = 's1'): SessionEvent => ({
  seq, session_id, kind: 'text_delta', payload: {}, shadow_sha: null, created_at: '2026-01-01T00:00:00Z',
})
const approval = (id: string, status: Approval['status'], created_at: string): Approval => ({
  id, session_id: 's1', tool_name: 'run_command', category: 'shell_build', subject: 'cargo build',
  status, note: null, created_at, resolved_at: null,
})

describe('applyFrame', () => {
  it('replaces projects and sessions on a snapshot', () => {
    const d = applyFrame(emptyData(), { type: 'STATE_SNAPSHOT', projects: [], sessions: [session('s1')] })
    expect(Object.keys(d.sessions)).toEqual(['s1'])
  })

  it('adds a session announced after the snapshot', () => {
    const d = applyFrame(emptyData(), { type: 'SESSION_CREATED', session: session('new') })
    expect(d.sessions.new?.status).toBe('idle')
  })

  it('keeps events ordered and ignores duplicates', () => {
    let d = emptyData()
    for (const seq of [2, 1, 2, 3]) d = applyFrame(d, { type: 'SESSION_EVENT', event: event(seq) })
    expect(d.events.s1?.map((e) => e.seq)).toEqual([1, 2, 3])
  })

  it('updates a known session status and ignores unknown sessions', () => {
    let d = applyFrame(emptyData(), { type: 'STATE_SNAPSHOT', projects: [], sessions: [session('s1')] })
    d = applyFrame(d, { type: 'SESSION_STATUS_CHANGED', session_id: 's1', status: 'running' })
    d = applyFrame(d, { type: 'SESSION_STATUS_CHANGED', session_id: 'nope', status: 'failed' })
    expect(d.sessions.s1?.status).toBe('running')
    expect(d.sessions.nope).toBeUndefined()
  })

  it('tracks approvals from request to resolution', () => {
    let d = applyFrame(emptyData(), { type: 'APPROVAL_REQUESTED', approval: approval('a1', 'pending', '2026-01-01T00:00:02Z') })
    d = applyFrame(d, { type: 'APPROVAL_REQUESTED', approval: approval('a2', 'pending', '2026-01-01T00:00:01Z') })
    expect(pendingApprovals(d).map((a) => a.id)).toEqual(['a2', 'a1'])
    d = applyFrame(d, { type: 'APPROVAL_RESOLVED', approval: approval('a2', 'approved', '2026-01-01T00:00:01Z') })
    expect(pendingApprovals(d).map((a) => a.id)).toEqual(['a1'])
  })

  it('ignores heartbeats', () => {
    const d = emptyData()
    expect(applyFrame(d, { type: 'HEARTBEAT', ts: 'x' })).toBe(d)
  })
})

describe('selectors', () => {
  it('lists sessions that need attention or failed', () => {
    const d = applyFrame(emptyData(), {
      type: 'STATE_SNAPSHOT', projects: [],
      sessions: [session('a', 'idle'), session('b', 'needs_attention'), session('c', 'failed')],
    })
    expect(attentionSessions(d).map((s) => s.id).sort()).toEqual(['b', 'c'])
  })

  it('mergeEvents prefers the newer copy of the same seq', () => {
    const old = event(1)
    const fresh = { ...event(1), payload: { text: 'new' } }
    expect(mergeEvents([old], [fresh])[0]?.payload).toEqual({ text: 'new' })
  })
})

describe('fleet slice', () => {
  const inst = (id: string): FleetInstance => ({ id, name: id, base_url: `https://${id}`, allow_plain_http: false, created_at: 1 })
  const status: FleetStatus = { reachable: true, latency_ms: 3 }
  it('loads, adds, records status, selects and removes', () => {
    let f = fleetReducer(emptyFleet(), { type: 'loaded', instances: [inst('a'), inst('b')] })
    f = fleetReducer(f, { type: 'status', id: 'a', status })
    f = fleetReducer(f, { type: 'select', id: 'a' })
    f = fleetReducer(f, { type: 'added', instance: inst('c') })
    expect(f.instances.map((i) => i.id)).toEqual(['a', 'b', 'c'])
    f = fleetReducer(f, { type: 'removed', id: 'a' })
    expect(f.instances.map((i) => i.id)).toEqual(['b', 'c'])
    expect(f.statuses.a).toBeUndefined()
    expect(f.selected).toBeNull()
  })
  it('drops statuses and the selection of instances gone after a reload', () => {
    let f = fleetReducer(emptyFleet(), { type: 'loaded', instances: [inst('a')] })
    f = fleetReducer(f, { type: 'status', id: 'a', status })
    f = fleetReducer(f, { type: 'select', id: 'a' })
    f = fleetReducer(f, { type: 'loaded', instances: [inst('b')] })
    expect(f).toEqual({ instances: [inst('b')], statuses: {}, selected: null })
  })
  it('never keeps a fleet token in store state after submit', async () => {
    globalThis.localStorage = new MemoryStorage()
    globalThis.sessionStorage = new MemoryStorage()
    const calls = mockFetch(() => json({ id: 'i1', name: 'box', base_url: 'https://box' }, 201))
    const secret = 'remote-secret-0123456789'
    const ok = await useStore.getState().addFleetInstance({ name: 'box', base_url: 'https://box', token: secret })
    expect(ok).toBe(true)
    expect((calls[0]?.body as { token: string }).token).toBe(secret)
    const state = useStore.getState()
    expect(state.fleet.instances.map((i) => i.id)).toEqual(['i1'])
    expect(JSON.stringify({ ...state })).not.toContain(secret)
  })
  it('learns the scope and asks for a login on 401', async () => {
    mockFetch(() => json({ scope: 'viewer' }))
    await useStore.getState().loadScope()
    expect(useStore.getState().scope).toBe('viewer')
    mockFetch(() => json({ error: 'no' }, 401))
    await useStore.getState().loadScope()
    expect(useStore.getState().needsLogin).toBe(true)
  })
})
