// Parser for the unified diff that `GET /v1/sessions/{id}/diff` returns, plus the message
// that routes a review comment back to the agent.

export interface DiffLine {
  kind: 'add' | 'del' | 'ctx'
  oldNo: number | null
  newNo: number | null
  text: string
}
export interface DiffHunk { header: string; lines: DiffLine[] }
export interface DiffFile {
  path: string
  status: 'modified' | 'added' | 'deleted' | 'renamed' | 'binary'
  hunks: DiffHunk[]
}

export function parseDiff(text: string): DiffFile[] {
  const files: DiffFile[] = []
  let file: DiffFile | null = null
  let hunk: DiffHunk | null = null
  let oldNo = 0
  let newNo = 0
  for (const line of text.split('\n')) {
    if (line.startsWith('diff --git ')) {
      const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line)
      file = { path: m?.[2] ?? line.slice(11), status: 'modified', hunks: [] }
      files.push(file)
      hunk = null
    } else if (!file) {
      continue
    } else if (line.startsWith('@@')) {
      const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line)
      oldNo = Number(m?.[1] ?? 0)
      newNo = Number(m?.[2] ?? 0)
      hunk = { header: line, lines: [] }
      file.hunks.push(hunk)
    } else if (hunk) {
      const body = line.slice(1)
      if (line.startsWith('+')) hunk.lines.push({ kind: 'add', oldNo: null, newNo: newNo++, text: body })
      else if (line.startsWith('-')) hunk.lines.push({ kind: 'del', oldNo: oldNo++, newNo: null, text: body })
      else if (line.startsWith(' ')) hunk.lines.push({ kind: 'ctx', oldNo: oldNo++, newNo: newNo++, text: body })
      // `\ No newline at end of file` and the trailing empty line are skipped.
    } else if (line.startsWith('new file mode')) file.status = 'added'
    else if (line.startsWith('deleted file mode')) file.status = 'deleted'
    else if (line.startsWith('rename from') || line.startsWith('rename to')) file.status = 'renamed'
    else if (line.startsWith('Binary files') || line.startsWith('GIT binary patch')) file.status = 'binary'
    else if (line.startsWith('+++ b/')) file.path = line.slice(6).replace(/\t.*$/, '')
  }
  return files
}

export interface ReviewComment {
  path: string
  lines: DiffLine[]
  /** Latest checkpoint of the session, so the agent knows which state was reviewed. */
  checkpoint: string | null
  comment: string
}

/** The turn prompt that carries a review comment to the agent. */
export function formatReviewComment({ path, lines, checkpoint, comment }: ReviewComment): string {
  const newNos = lines.map((l) => l.newNo).filter((n): n is number => n !== null)
  const oldNos = lines.map((l) => l.oldNo).filter((n): n is number => n !== null)
  const range = (nos: number[]) => (nos[0] === nos[nos.length - 1] ? `${nos[0]}` : `${nos[0]}-${nos[nos.length - 1]}`)
  const where = newNos.length ? `lines ${range(newNos)}` : `removed lines ${range(oldNos)} of the original`
  const quoted = lines.map((l) => `> ${l.kind === 'add' ? '+' : l.kind === 'del' ? '-' : ' '}${l.text}`).join('\n')
  const at = checkpoint ? ` (checkpoint ${checkpoint.slice(0, 7)})` : ''
  return `Review comment on \`${path}\`, ${where}${at}:\n${quoted}\n\n${comment.trim()}`
}
