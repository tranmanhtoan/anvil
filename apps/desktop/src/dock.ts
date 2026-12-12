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

export interface ContextSummary {
  used: number
  window: number
  left: number
  /** Share of the window in use (0-100). */
  percent: number
}
/** How full the engine's context window was at the end of the last turn that reported it. */
export function contextSummary(events: SessionEvent[]): ContextSummary | null {
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i]
    const u = e?.kind === 'turn_complete' ? (e.payload.usage as Record<string, number> | undefined) : undefined
    const window = u?.context_window ?? 0
    const tokens = u?.context_tokens ?? 0
    if (window > 0 && tokens > 0) {
      const used = Math.min(tokens, window)
      return { used, window, left: window - used, percent: Math.round((used / window) * 100) }
    }
  }
  return null
}
export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = n / 1024
  let i = 0
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++ }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`
}

export interface QuotaWindow { label: string; used_percent: number; resets_at: number | null }
/** Usage-limit windows from the latest turn that reported any (Codex today). */
export function quotaWindows(events: SessionEvent[]): QuotaWindow[] {
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i]
    const q = e?.kind === 'turn_complete' ? e.payload.quota : undefined
    if (Array.isArray(q) && q.length > 0) return q as QuotaWindow[]
  }
  return []
}
/** "resets in 2h 10m" from a unix-seconds timestamp; empty when unknown or past. */
export function resetsIn(resetsAt: number | null, nowMs: number): string {
  if (resetsAt === null) return ''
  const mins = Math.round((resetsAt * 1000 - nowMs) / 60000)
  if (mins <= 0) return ''
  const d = Math.floor(mins / 1440), h = Math.floor((mins % 1440) / 60), m = mins % 60
  return `resets in ${d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m`}`
}
