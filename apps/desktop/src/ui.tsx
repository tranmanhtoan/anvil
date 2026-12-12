import type { ButtonHTMLAttributes, ReactNode } from 'react'
import type { SessionStatus, SpecWaveState } from './api'

/* ---------- icons: one authored set, 1.6 stroke on a 20 grid ---------- */

const PATHS = {
  inbox: 'M3 11.5 5.2 4.8A1.5 1.5 0 0 1 6.6 3.8h6.8a1.5 1.5 0 0 1 1.4 1l2.2 6.7M3 11.5v3.2a1.5 1.5 0 0 0 1.5 1.5h11a1.5 1.5 0 0 0 1.5-1.5v-3.2M3 11.5h4.2a1 1 0 0 1 1 .9 1.9 1.9 0 0 0 3.6 0 1 1 0 0 1 1-.9H17',
  route: 'M5 4.5a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 0 0 0-3.6ZM15 11.9a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 0 0 0-3.6ZM6.8 6.3h3.7a2.5 2.5 0 0 1 2.5 2.5v0a2.5 2.5 0 0 0 2.5 2.5h0.2',
  folder: 'M3.5 6A1.5 1.5 0 0 1 5 4.5h3l1.5 1.8H15A1.5 1.5 0 0 1 16.5 7.8v6.7A1.5 1.5 0 0 1 15 16H5a1.5 1.5 0 0 1-1.5-1.5V6Z',
  edit: 'M12.5 4.5 15.5 7.5 7.5 15.5H4.5v-3l8-8Z',
  trash: 'M4.5 6h11M8 6V4.5h4V6m-6 0 .6 9.5h6.8L14 6M8.5 9v4m3-4v4',
  plus: 'M10 4.5v11M4.5 10h11',
  check: 'm4.5 10.5 3.5 3.5 7.5-8',
  x: 'm5.5 5.5 9 9m0-9-9 9',
  send: 'M3.8 10 16.2 4.2 12 16l-2.2-4.6L3.8 10Zm6-.2 3-2.6',
  chat: 'M4 5.5A1.5 1.5 0 0 1 5.5 4h9A1.5 1.5 0 0 1 16 5.5v6a1.5 1.5 0 0 1-1.5 1.5H9l-3.5 3v-3h0A1.5 1.5 0 0 1 4 11.5v-6Z',
  diff: 'M7 4v8m0 0a2 2 0 1 0 0 4 2 2 0 0 0 0-4Zm0-8a2 2 0 1 0 0-4 2 2 0 0 0 0 4Zm6.5 12V8.5A2.5 2.5 0 0 0 11 6h-1.5m4-2v4',
  terminal: 'm5 6.5 3.5 3.5L5 13.5M10.5 14H15M4 3.5h12A1.5 1.5 0 0 1 17.5 5v10A1.5 1.5 0 0 1 16 16.5H4A1.5 1.5 0 0 1 2.5 15V5A1.5 1.5 0 0 1 4 3.5Z',
  rewind: 'M4.5 10a5.5 5.5 0 1 0 1.8-4.1M4.5 4.5v3.2h3.2',
  fork: 'M6 4.5v3.2a2 2 0 0 0 2 2h4a2 2 0 0 0 2-2V4.5M10 9.7v5.8M6 3a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm8 0a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Zm-4 12a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3Z',
  wrench: 'M12.8 4.2a3.4 3.4 0 0 0-3.1 4.6l-5 5a1.4 1.4 0 0 0 2 2l5-5a3.4 3.4 0 0 0 4.5-3.2l-2 2-2-.6-.6-2 2-2a3.4 3.4 0 0 0-.8-.8Z',
  chevron: 'm7.5 5 5 5-5 5',
  search: 'M9 3.8a5.2 5.2 0 1 0 0 10.4A5.2 5.2 0 0 0 9 3.8ZM13 13l3.5 3.5',
  play: 'M6.5 4.8v10.4L15.5 10 6.5 4.8Z',
  alert: 'M10 3.5 17 16H3L10 3.5ZM10 8.5v3.2M10 13.6v.2',
  anvil: 'M3 5.5h12.2c0 2.2-1.6 3.6-3.4 3.9v2.1H14V14H6v-2.5h2.2V9.4C5.6 9.1 3.5 7.6 3 5.5Z',
  sun: 'M10 6.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7ZM10 2.5v1.6M10 15.9v1.6M2.5 10h1.6M15.9 10h1.6M4.7 4.7l1.1 1.1M14.2 14.2l1.1 1.1M15.3 4.7l-1.1 1.1M5.8 14.2l-1.1 1.1',
  moon: 'M15.5 11.8A5.8 5.8 0 0 1 8.2 4.5a5.8 5.8 0 1 0 7.3 7.3Z',
  sidebar: 'M3.5 4.5h13A1.5 1.5 0 0 1 18 6v8a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 2 14V6a1.5 1.5 0 0 1 1.5-1.5ZM7.2 4.5v11',
  refresh: 'M15.5 10a5.5 5.5 0 1 1-1.6-3.9M15.5 4.5v3.2h-3.2',
} as const

export type IconName = keyof typeof PATHS

export function Icon({ name, size = 16, className = '' }: { name: IconName; size?: number; className?: string }) {
  return (
    <svg
      viewBox="0 0 20 20"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth={1.6}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={`shrink-0 ${className}`}
    >
      <path d={PATHS[name]} />
    </svg>
  )
}

/* ---------- engines are routes: a coloured round bullet with the engine's letter ---------- */

const ROUTE: Record<string, { color: string; letter: string }> = {
  'claude-code': { color: 'bg-route-claude', letter: 'C' },
  codex: { color: 'bg-route-codex', letter: 'X' },
  kiro: { color: 'bg-route-kiro', letter: 'K' },
  antigravity: { color: 'bg-route-antigravity', letter: 'A' },
  local: { color: 'bg-route-local', letter: 'L' },
  rovo: { color: 'bg-route-rovo', letter: 'R' },
  mock: { color: 'bg-route-mock', letter: 'M' },
}

export function EngineBullet({ engine, size = 22 }: { engine: string; size?: number }) {
  const r = ROUTE[engine] ?? { color: 'bg-route-mock', letter: engine.slice(0, 1).toUpperCase() || '?' }
  return (
    <span
      title={engine}
      style={{ width: size, height: size, fontSize: Math.round(size * 0.5) }}
      className={`grid shrink-0 place-items-center rounded-full font-bold leading-none text-white ${r.color}`}
    >
      {r.letter}
    </span>
  )
}

/* ---------- badges ---------- */

const TONES = {
  neutral: 'bg-sunken text-ink-2',
  good: 'bg-ok-soft text-ok',
  warn: 'bg-warn-soft text-warn',
  bad: 'bg-bad-soft text-bad',
  info: 'bg-accent-soft text-accent',
}
type Tone = keyof typeof TONES

export function Badge({ tone = 'neutral', children }: { tone?: Tone; children: ReactNode }) {
  return (
    <span className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-xs font-medium leading-4 ${TONES[tone]}`}>
      {children}
    </span>
  )
}

export const sessionTone = (s: SessionStatus): Tone =>
  ({ idle: 'neutral', running: 'info', needs_attention: 'warn', paused: 'neutral', failed: 'bad', done: 'good' }[s] as Tone)

export const taskTone = (s: SpecWaveState): Tone =>
  ({ pending: 'neutral', queued: 'neutral', running: 'info', verifying: 'info', done: 'good', blocked: 'bad' }[s] as Tone)

export const statusLabel = (s: SessionStatus): string => (s === 'needs_attention' ? 'needs a look' : s)

/** What a broker tool category means to a person. */
export function categoryLabel(category: string): { verb: string; badge: string; tone: Tone } {
  switch (category) {
    case 'fs_write':
      return { verb: 'edit a file', badge: 'Edit', tone: 'warn' }
    case 'fs_read':
      return { verb: 'read a file', badge: 'Read', tone: 'neutral' }
    case 'shell_safe':
      return { verb: 'run a command', badge: 'Command', tone: 'neutral' }
    case 'shell_build':
      return { verb: 'run a command', badge: 'Command', tone: 'warn' }
    case 'network':
      return { verb: 'use the network', badge: 'Network', tone: 'bad' }
    case 'mcp':
      return { verb: 'use a connected service', badge: 'Service', tone: 'bad' }
    case 'git_push':
      return { verb: 'push to a remote', badge: 'Push', tone: 'bad' }
    default:
      return { verb: 'use a tool', badge: category, tone: 'neutral' }
  }
}

/* ---------- controls ---------- */

export function Button({
  tone = 'default',
  size = 'md',
  icon,
  children,
  className = '',
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  tone?: 'default' | 'primary' | 'danger' | 'quiet'
  size?: 'sm' | 'md'
  icon?: IconName
}) {
  const colors = {
    default: 'bg-surface text-ink border-line-strong hover:bg-sunken shadow-[0_1px_1px_rgb(16_20_26/0.03)]',
    primary: 'bg-ink text-surface border-ink hover:opacity-90',
    danger: 'bg-surface text-bad border-line-strong hover:bg-bad-soft hover:border-bad',
    quiet: 'bg-transparent text-ink-2 border-transparent hover:bg-sunken hover:text-ink',
  }[tone]
  const sizing = size === 'sm' ? 'px-2.5 py-1 text-xs rounded-md' : 'px-3 py-1.5 text-[13px] rounded-lg'
  return (
    <button
      {...props}
      className={`inline-flex items-center justify-center gap-1.5 border font-medium transition-all duration-150 active:scale-[0.98] disabled:cursor-not-allowed disabled:opacity-45 disabled:active:scale-100 ${sizing} ${colors} ${className}`}
    >
      {icon && <Icon name={icon} size={size === 'sm' ? 14 : 15} />}
      {children}
    </button>
  )
}

export const Kbd = ({ children }: { children: ReactNode }) => (
  <kbd className="rounded border border-line bg-canvas px-1.5 py-px text-[11px] font-medium leading-4 text-ink-3">
    {children}
  </kbd>
)

export const Empty = ({ children, icon }: { children: ReactNode; icon?: IconName }) => (
  <div className="mx-auto flex max-w-md flex-col items-center gap-2 px-6 py-16 text-center text-ink-3">
    {icon && <Icon name={icon} size={28} className="text-line-strong" />}
    <div>{children}</div>
  </div>
)

export const Field = ({ label, children }: { label: string; children: ReactNode }) => (
  <label className="flex flex-col gap-1 text-xs font-medium text-ink-2">
    {label}
    {children}
  </label>
)

export const selectClass =
  'w-full rounded-lg border border-line-strong bg-surface px-2.5 py-1.5 text-[13px] text-ink transition-colors hover:border-ink-3'

export const shortSha = (sha: string | null) => (sha ? sha.slice(0, 7) : '')

/** UUIDv7 starts with a shared timestamp prefix, so the trailing characters distinguish siblings. */
export const shortId = (id: string) => id.slice(-6)

export function ago(iso: string): string {
  const s = Math.max(0, Math.round((Date.now() - new Date(iso).getTime()) / 1000))
  if (s < 60) return `${s}s ago`
  if (s < 3600) return `${Math.floor(s / 60)}m ago`
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`
  return `${Math.floor(s / 86400)}d ago`
}
