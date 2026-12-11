import type { ReactNode } from 'react'
import type { SessionStatus, SpecWaveState } from './api'

const TONES = {
  neutral: 'bg-slate-700/50 text-slate-300',
  good: 'bg-emerald-500/15 text-emerald-300',
  warn: 'bg-amber-500/15 text-amber-300',
  bad: 'bg-red-500/15 text-red-300',
  info: 'bg-sky-500/15 text-sky-300',
}

export function Badge({ tone = 'neutral', children }: { tone?: Tone; children: ReactNode }) {
  return <span className={`inline-block rounded px-1.5 py-0.5 text-[11px] font-medium ${TONES[tone]}`}>{children}</span>
}

type Tone = keyof typeof TONES

export const sessionTone = (s: SessionStatus): Tone =>
  ({ idle: 'neutral', running: 'info', needs_attention: 'warn', paused: 'neutral', failed: 'bad', done: 'good' }[s] as Tone)

export const taskTone = (s: SpecWaveState): Tone =>
  ({ pending: 'neutral', queued: 'neutral', running: 'info', verifying: 'info', done: 'good', blocked: 'bad' }[s] as Tone)

export function Button({
  tone = 'default',
  ...props
}: React.ButtonHTMLAttributes<HTMLButtonElement> & { tone?: 'default' | 'primary' | 'danger' }) {
  const colors = {
    default: 'bg-slate-700/60 hover:bg-slate-600/70',
    primary: 'bg-sky-600 hover:bg-sky-500 text-white',
    danger: 'bg-red-600/80 hover:bg-red-500 text-white',
  }[tone]
  return (
    <button
      {...props}
      className={`rounded px-2.5 py-1 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-40 ${colors} ${props.className ?? ''}`}
    />
  )
}

export const Kbd = ({ children }: { children: ReactNode }) => (
  <kbd className="rounded border border-slate-600 bg-slate-800 px-1 text-[10px] text-slate-300">{children}</kbd>
)

export const Empty = ({ children }: { children: ReactNode }) => (
  <div className="p-8 text-center text-slate-500">{children}</div>
)

export const shortSha = (sha: string | null) => (sha ? sha.slice(0, 7) : '')

export function ago(iso: string): string {
  const s = Math.max(0, Math.round((Date.now() - new Date(iso).getTime()) / 1000))
  if (s < 60) return `${s}s ago`
  if (s < 3600) return `${Math.floor(s / 60)}m ago`
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`
  return `${Math.floor(s / 86400)}d ago`
}
