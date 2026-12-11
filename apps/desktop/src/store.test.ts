import { describe, expect, it } from 'vitest'
import type { Approval, Session, SessionEvent } from './api'
import { applyFrame, attentionSessions, emptyData, mergeEvents, pendingApprovals } from './store'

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
