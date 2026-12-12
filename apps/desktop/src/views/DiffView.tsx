import { useCallback, useEffect, useMemo, useState } from 'react'
import { api } from '../api'
import { type DiffFile, formatReviewComment, parseDiff } from '../diff'
import { Badge, Button, Empty } from '../ui'

interface Selection { file: number; hunk: number; anchor: number; from: number; to: number }

const ROW = { add: 'bg-emerald-500/10', del: 'bg-red-500/10', ctx: '' }
const SIGN = { add: '+', del: '-', ctx: ' ' }

/** Changes of a session against the user's HEAD. Click a line (shift-click for a range) to
 *  comment; the comment goes to the agent as the next turn. */
export function DiffView({
  sessionId,
  refreshKey,
  checkpoint,
  disabled,
  onComment,
}: {
  sessionId: string
  /** Changes whenever the session produced new events, to refetch the diff. */
  refreshKey: number
  checkpoint: string | null
  disabled: boolean
  onComment: (prompt: string) => void
}) {
  const [files, setFiles] = useState<DiffFile[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [sel, setSel] = useState<Selection | null>(null)
  const [comment, setComment] = useState('')

  const load = useCallback(async () => {
    try {
      setFiles(parseDiff((await api.diff(sessionId)).diff))
      setError(null)
    } catch (e) {
      setError((e as Error).message)
    }
  }, [sessionId])

  useEffect(() => {
    setSel(null)
    void load()
  }, [load, refreshKey])

  const selected = useMemo(() => {
    if (!sel || !files) return null
    const file = files[sel.file]
    const lines = file?.hunks[sel.hunk]?.lines.slice(sel.from, sel.to + 1)
    return file && lines ? { path: file.path, lines } : null
  }, [sel, files])

  const click = (file: number, hunk: number, i: number, shift: boolean) => {
    setSel((s) => {
      if (shift && s && s.file === file && s.hunk === hunk) {
        return { ...s, from: Math.min(s.anchor, i), to: Math.max(s.anchor, i) }
      }
      return { file, hunk, anchor: i, from: i, to: i }
    })
    setComment('')
  }

  const submit = () => {
    if (!selected || !comment.trim()) return
    onComment(formatReviewComment({ ...selected, checkpoint, comment }))
    setSel(null)
    setComment('')
  }

  if (error) return <Empty>{error}</Empty>
  if (!files) return <Empty>Loading changes…</Empty>
  if (files.length === 0) return <Empty>No changes yet.</Empty>

  return (
    <div className="space-y-4 p-4">
      <div className="flex items-center gap-2 text-xs text-slate-500">
        {files.length} file(s) changed. Click a line to comment; shift-click extends the range.
        <Button className="ml-auto" onClick={() => void load()}>Refresh</Button>
      </div>
      {files.map((f, fi) => (
        <section key={f.path} className="overflow-hidden rounded border border-slate-700/60">
          <h3 className="flex items-center gap-2 bg-slate-800/60 px-3 py-1.5 font-mono text-xs">
            {f.path}
            <Badge tone={f.status === 'added' ? 'good' : f.status === 'deleted' ? 'bad' : 'neutral'}>{f.status}</Badge>
          </h3>
          {f.status === 'binary' && <div className="px-3 py-2 text-xs text-slate-500">Binary file, not shown.</div>}
          {f.hunks.map((h, hi) => (
            <div key={hi} className="font-mono text-xs">
              <div className="bg-sky-500/10 px-3 py-0.5 text-sky-300">{h.header}</div>
              {h.lines.map((l, li) => {
                const on = sel && sel.file === fi && sel.hunk === hi && li >= sel.from && li <= sel.to
                const last = on && sel && li === sel.to
                return (
                  <div key={li}>
                    <div
                      role="button"
                      tabIndex={0}
                      aria-pressed={!!on}
                      onClick={(e) => click(fi, hi, li, e.shiftKey)}
                      onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); click(fi, hi, li, e.shiftKey) } }}
                      className={`flex cursor-pointer whitespace-pre ${on ? 'bg-sky-500/25' : ROW[l.kind]} hover:brightness-125`}
                    >
                      <span className="w-10 shrink-0 select-none pr-1 text-right text-slate-600">{l.oldNo ?? ''}</span>
                      <span className="w-10 shrink-0 select-none pr-2 text-right text-slate-600">{l.newNo ?? ''}</span>
                      <span className="w-4 shrink-0 select-none text-slate-500">{SIGN[l.kind]}</span>
                      <span>{l.text}</span>
                    </div>
                    {last && (
                      <form
                        className="flex gap-2 border-y border-sky-500/30 bg-slate-900 p-2 font-sans"
                        onSubmit={(e) => { e.preventDefault(); submit() }}
                      >
                        <textarea
                          autoFocus
                          aria-label="Review comment"
                          rows={2}
                          value={comment}
                          onChange={(e) => setComment(e.target.value)}
                          onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); submit() } }}
                          placeholder="Tell the agent what to change here  (Ctrl/Cmd+Enter to send)"
                          className="flex-1 resize-none rounded border border-slate-700 bg-slate-950 p-2"
                        />
                        <div className="flex flex-col gap-1">
                          <Button tone="primary" type="submit" disabled={disabled || !comment.trim()}>Send to agent</Button>
                          <Button type="button" onClick={() => setSel(null)}>Cancel</Button>
                        </div>
                      </form>
                    )}
                  </div>
                )
              })}
            </div>
          ))}
        </section>
      ))}
    </div>
  )
}
