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
