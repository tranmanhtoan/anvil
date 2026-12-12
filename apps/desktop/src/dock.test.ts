import { describe, expect, it } from 'vitest'
import type { SessionEvent } from './api'
import { checkpoints, handoffPrompt, lastPrompt } from './dock'

const ev = (seq: number, kind: SessionEvent['kind'], payload: Record<string, unknown>, sha: string | null = null): SessionEvent => ({
  seq, session_id: 's', kind, payload, shadow_sha: sha, created_at: '2026-01-01T00:00:00Z',
})

const events = [
  ev(1, 'turn_complete', { phase: 'worktree_initialized' }, 'aaa'),
  ev(2, 'turn_start', { prompt: 'first' }, 'bbb'),
  ev(3, 'turn_complete', { changed_files: ['a.rs'] }, 'ccc'),
  ev(4, 'turn_start', { prompt: 'second' }, 'ccc'),
  ev(5, 'turn_complete', { changed_files: [] }, 'ddd'),
]

describe('dock helpers', () => {
  it('lists the start and the end of each turn, skipping pre-turn snapshots', () => {
    expect(checkpoints(events).map((c) => [c.sha, c.label, c.files])).toEqual([
      ['aaa', 'start', []],
      ['ccc', 'after turn 1', ['a.rs']],
      ['ddd', 'after turn 2', []],
    ])
  })

  it('finds the last user instruction', () => {
    expect(lastPrompt(events)).toBe('second')
    expect(lastPrompt([])).toBe('')
  })

  it('builds a handoff prompt that carries goal, files and dead ends', () => {
    const p = handoffPrompt({
      source_session_id: 's', source_engine_id: 'kiro', goal: 'fix login', files: ['a.rs', 'b.rs'],
      diff_summary: '', invariants: [], dead_ends: ['patching the cache'], shadow_sha: null,
    })
    expect(p).toContain('handed over from kiro. Goal: fix login')
    expect(p).toContain('Files changed so far: a.rs, b.rs.')
    expect(p).toContain('did not work: patching the cache')
  })
})
