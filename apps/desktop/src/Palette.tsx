import { useEffect, useMemo, useRef, useState } from 'react'
import { Icon } from './ui'

export interface Command { id: string; label: string; run: () => void }

/** Cmd/Ctrl+K: type to filter, arrows to move, Enter to run, Esc to close. */
export function Palette({ commands, onClose }: { commands: Command[]; onClose: () => void }) {
  const [q, setQ] = useState('')
  const [i, setI] = useState(0)
  const input = useRef<HTMLInputElement>(null)
  const shown = useMemo(() => commands.filter((c) => c.label.toLowerCase().includes(q.toLowerCase())).slice(0, 12), [commands, q])
  useEffect(() => {
    input.current?.focus()
  }, [])

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') onClose()
    else if (e.key === 'ArrowDown') { e.preventDefault(); setI((n) => Math.min(n + 1, shown.length - 1)) }
    else if (e.key === 'ArrowUp') { e.preventDefault(); setI((n) => Math.max(n - 1, 0)) }
    else if (e.key === 'Enter') { shown[i]?.run(); onClose() }
  }

  return (
    <div className="fixed inset-0 z-50 flex items-start justify-center bg-black/40 pt-24 backdrop-blur-[2px]" onMouseDown={onClose}>
      <div
        role="dialog"
        aria-label="Command palette"
        className="rise w-[34rem] overflow-hidden rounded-xl border border-line bg-surface shadow-pop"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2.5 border-b border-line px-3.5">
          <Icon name="search" size={17} className="text-ink-3" />
          <input
            ref={input}
            value={q}
            onChange={(e) => { setQ(e.target.value); setI(0) }}
            onKeyDown={onKey}
            placeholder="Go to…"
            className="w-full bg-transparent py-3.5 text-[15px] outline-none placeholder:text-ink-3"
          />
        </div>
        <ul className="max-h-72 overflow-auto p-1.5">
          {shown.map((c, n) => (
            <li key={c.id}>
              <button
                onMouseEnter={() => setI(n)}
                onClick={() => { c.run(); onClose() }}
                className={`w-full rounded-lg px-3 py-2 text-left text-[13.5px] transition-colors ${n === i ? 'bg-sunken font-medium text-ink' : 'text-ink-2'}`}
              >
                {c.label}
              </button>
            </li>
          ))}
          {shown.length === 0 && <li className="px-3 py-3 text-[13.5px] text-ink-3">Nothing matches “{q}”.</li>}
        </ul>
      </div>
    </div>
  )
}
