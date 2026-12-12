import { describe, expect, it } from 'vitest'
import type { SessionEvent } from './api'
import { checkpoints, compactCount, handoffPrompt, lastPrompt, usageSummary, contextSummary, formatBytes, quotaWindows, resetsIn } from './dock'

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

describe('usageSummary', () => {
  const done = (seq: number, usage?: Record<string, number>) => ev(seq, 'turn_complete', usage ? { usage } : {}, `sha${seq}`)

  it('sums reported usage and takes the cache share from the last turn', () => {
    const s = usageSummary([
      done(1, { input_tokens: 1000, output_tokens: 50, cached_tokens: 0 }),
      done(2, { input_tokens: 2000, output_tokens: 150, cached_tokens: 1500 }),
    ])
    expect(s).toEqual({ input: 3000, output: 200, cachePercent: 75 })
  })

  it('is null when no engine reported tokens and has no cache share when unreported', () => {
    expect(usageSummary([done(1), done(2, { input_tokens: 0, output_tokens: 0, cached_tokens: 0 })])).toBeNull()
    expect(usageSummary([done(1, { input_tokens: 10, output_tokens: 1, cached_tokens: 0 })])?.cachePercent).toBeNull()
  })

  it('formats counts compactly', () => {
    expect([compactCount(950), compactCount(12345)]).toEqual(['950', '12.3k'])
  })
})

describe('context and disk helpers', () => {
  it('reports the context window left after the latest turn that reported it', () => {
    const e = [
      ev(1, 'turn_complete', { usage: { context_tokens: 8000, context_window: 32000 } }),
      ev(2, 'turn_complete', { usage: { input_tokens: 0 } }),
    ]
    expect(contextSummary(e)).toEqual({ used: 8000, window: 32000, left: 24000, percent: 25 })
    expect(contextSummary([ev(1, 'turn_complete', { usage: { context_tokens: 5, context_window: 0 } })])).toBeNull()
  })
  it('formats byte counts', () => {
    expect(formatBytes(512)).toBe('512 B')
    expect(formatBytes(1536)).toBe('1.5 KB')
    expect(formatBytes(5 * 1024 ** 3)).toBe('5.0 GB')
  })
})

describe('quota helpers', () => {
  it('takes the quota of the latest turn that has one', () => {
    const q = [{ label: '5-hour window', used_percent: 37, resets_at: 100 }]
    expect(quotaWindows([ev(1, 'turn_complete', { quota: q }), ev(2, 'turn_complete', { quota: [] })])).toEqual(q)
    expect(quotaWindows([])).toEqual([])
  })
  it('words the time until reset', () => {
    expect(resetsIn(null, 0)).toBe('')
    expect(resetsIn(60, 120000)).toBe('')
    expect(resetsIn(7500, 0)).toBe('resets in 2h 5m')
    expect(resetsIn(2 * 86400 + 3600, 0)).toBe('resets in 2d 1h')
  })
})
