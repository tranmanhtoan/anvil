import { useEffect, useMemo, useRef, useState } from 'react'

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
    <div className="fixed inset-0 z-50 flex items-start justify-center bg-black/50 pt-24" onMouseDown={onClose}>
      <div role="dialog" aria-label="Command palette" className="w-[32rem] rounded-lg border border-slate-700 bg-slate-900 shadow-xl" onMouseDown={(e) => e.stopPropagation()}>
        <input
          ref={input}
          value={q}
          onChange={(e) => { setQ(e.target.value); setI(0) }}
          onKeyDown={onKey}
          placeholder="Go to…"
          className="w-full rounded-t-lg border-b border-slate-700 bg-transparent px-3 py-2 outline-none"
        />
        <ul className="max-h-72 overflow-auto py-1">
          {shown.map((c, n) => (
            <li key={c.id}>
              <button
                onMouseEnter={() => setI(n)}
                onClick={() => { c.run(); onClose() }}
                className={`w-full px-3 py-1.5 text-left ${n === i ? 'bg-sky-600/30' : ''}`}
              >
                {c.label}
              </button>
            </li>
          ))}
          {shown.length === 0 && <li className="px-3 py-2 text-slate-500">No match</li>}
        </ul>
      </div>
    </div>
  )
}
