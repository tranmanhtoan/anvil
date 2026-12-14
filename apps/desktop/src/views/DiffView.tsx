import { useCallback, useEffect, useMemo, useState } from 'react'
import { api } from '../api'
import { type DiffFile, formatReviewComment, parseDiff } from '../diff'
import { Badge, Button, Empty } from '../ui'

interface Selection { file: number; hunk: number; anchor: number; from: number; to: number }

const ROW = { add: 'bg-[#e9f6ef]', del: 'bg-[#fcebec]', ctx: 'bg-surface' }
const SIGN = { add: '+', del: '-', ctx: ' ' }

/** Changes of a session against the user's HEAD. Click a line (shift-click for a range) to
 *  comment; the comment goes to the agent as the next turn. */
export function DiffView({
  sessionId,
  refreshKey,
  checkpoint,
  disabled,
  onComment,
  fetchDiff,
}: {
  sessionId: string
  /** Changes whenever the session produced new events, to refetch the diff. */
  refreshKey: number
  checkpoint: string | null
  disabled: boolean
  onComment: (prompt: string) => void
  /** Where the diff comes from; defaults to this daemon's session (the Fleet view passes the proxy). */
  fetchDiff?: () => Promise<{ diff: string }>
}) {
  const [files, setFiles] = useState<DiffFile[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [sel, setSel] = useState<Selection | null>(null)
  const [comment, setComment] = useState('')

  const load = useCallback(async () => {
    try {
      setFiles(parseDiff((await (fetchDiff ? fetchDiff() : api.diff(sessionId))).diff))
      setError(null)
    } catch (e) {
      setError((e as Error).message)
    }
  }, [sessionId, fetchDiff])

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

  if (error) return <Empty icon="alert">{error}</Empty>
  if (!files) return <Empty icon="diff">Loading changes…</Empty>
  if (files.length === 0) return <Empty icon="diff">No changes yet. When the agent edits files they show up here.</Empty>

  return (
    <div className="mx-auto max-w-5xl space-y-4 px-6 py-5">
      <div className="flex items-center gap-2 text-[13px] text-ink-3">
        {files.length} file(s) changed. Click a line to comment; shift-click extends the range.
        <Button className="ml-auto" icon="rewind" onClick={() => void load()}>Refresh</Button>
      </div>
      {files.map((f, fi) => (
        <section key={f.path} className="overflow-hidden rounded-xl border border-line bg-surface shadow-card">
          <h3 className="mono flex items-center gap-2 border-b border-line bg-canvas px-3.5 py-2 text-[13px] font-semibold">
            {f.path}
            <Badge tone={f.status === 'added' ? 'good' : f.status === 'deleted' ? 'bad' : 'neutral'}>{f.status}</Badge>
          </h3>
          {f.status === 'binary' && <div className="px-3.5 py-2.5 text-[13px] text-ink-3">Binary file, not shown.</div>}
          {f.hunks.map((h, hi) => (
            <div key={hi} className="mono text-[12.5px] leading-[1.55]">
              <div className="bg-accent-soft px-3.5 py-0.5 text-[12px] text-[#3150b8]">{h.header}</div>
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
                      className={`flex cursor-pointer whitespace-pre ${on ? 'bg-[#dbe5ff]' : ROW[l.kind]} hover:brightness-[0.97]`}
                    >
                      <span className="w-10 shrink-0 select-none pr-1 text-right text-line-strong">{l.oldNo ?? ''}</span>
                      <span className="w-10 shrink-0 select-none pr-2 text-right text-ink-3">{l.newNo ?? ''}</span>
                      <span className="w-4 shrink-0 select-none text-ink-3">{SIGN[l.kind]}</span>
                      <span>{l.text}</span>
                    </div>
                    {last && (
                      <form
                        className="flex gap-2 border-y border-accent/30 bg-surface p-3 font-sans"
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
                          className="flex-1 resize-none rounded-lg border border-line-strong bg-surface px-3 py-2 text-[13.5px] hover:border-ink-3 focus:border-ink"
                        />
                        <div className="flex flex-col gap-1">
                          <Button tone="primary" type="submit" icon="send" disabled={disabled || !comment.trim()}>Send to agent</Button>
                          <Button tone="quiet" type="button" onClick={() => setSel(null)}>Cancel</Button>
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
