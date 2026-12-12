import type { HandoffPacket, SessionEvent } from './api'

export interface Checkpoint {
  sha: string
  label: string
  files: string[]
}

/** The restorable states of a session, oldest first: its start, then the end of every turn. */
export function checkpoints(events: SessionEvent[]): Checkpoint[] {
  const out: Checkpoint[] = []
  let turn = 0
  for (const e of events) {
    if (e.kind !== 'turn_complete' || !e.shadow_sha) continue
    const files = Array.isArray(e.payload.changed_files) ? (e.payload.changed_files as string[]) : []
    const start = out.length === 0 && e.payload.phase === 'worktree_initialized'
    out.push({ sha: e.shadow_sha, label: start ? 'start' : `after turn ${++turn}`, files })
  }
  return out
}

/** Text the new agent needs after a fork; the daemon stores the packet but does not send it. */
export function handoffPrompt(h: HandoffPacket): string {
  const lines = [`This task was handed over from ${h.source_engine_id}. Goal: ${h.goal}`]
  if (h.files.length) lines.push(`Files changed so far: ${h.files.join(', ')}.`)
  if (h.dead_ends.length) lines.push(`Approaches that did not work: ${h.dead_ends.join('; ')}.`)
  lines.push('The sandbox already contains the work done so far. Continue from there.')
  return lines.join('\n')
}

/** Last instruction the user gave, a sensible default goal for a fork. */
export function lastPrompt(events: SessionEvent[]): string {
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i]
    if (e?.kind === 'turn_start' && typeof e.payload.prompt === 'string') return e.payload.prompt
  }
  return ''
}

export interface UsageSummary {
  input: number
  output: number
  /** Share of the last turn's prompt tokens served from the server's KV cache (0-100), or null if unreported. */
  cachePercent: number | null
}

/** Sums the token usage engines reported on `turn_complete`; null when none did. */
export function usageSummary(events: SessionEvent[]): UsageSummary | null {
  let input = 0
  let output = 0
  let last: { input: number; cached: number } | null = null
  for (const e of events) {
    const u = e.kind === 'turn_complete' ? (e.payload.usage as Record<string, number> | undefined) : undefined
    if (!u || !(u.input_tokens || u.output_tokens)) continue
    input += u.input_tokens ?? 0
    output += u.output_tokens ?? 0
    last = { input: u.input_tokens ?? 0, cached: u.cached_tokens ?? 0 }
  }
  if (!last) return null
  const reported = last.input > 0 && last.cached > 0
  return { input, output, cachePercent: reported ? Math.round((last.cached / last.input) * 100) : null }
}

export const compactCount = (n: number): string => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n))
