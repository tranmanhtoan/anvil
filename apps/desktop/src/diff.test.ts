import { describe, expect, it } from 'vitest'
import { formatReviewComment, parseDiff } from './diff'

const SAMPLE = `diff --git a/src/a.rs b/src/a.rs
index 111..222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,4 @@
 fn a() {}
-fn old() {}
+fn new() {}
+fn extra() {}
 fn z() {}
\\ No newline at end of file
diff --git a/notes.txt b/notes.txt
new file mode 100644
index 000..333
--- /dev/null
+++ b/notes.txt
@@ -0,0 +1 @@
+hello
diff --git a/img.png b/img.png
index 1..2 100644
GIT binary patch
literal 4
`

describe('parseDiff', () => {
  const files = parseDiff(SAMPLE)

  it('splits files and detects added and binary ones', () => {
    expect(files.map((f) => [f.path, f.status])).toEqual([
      ['src/a.rs', 'modified'],
      ['notes.txt', 'added'],
      ['img.png', 'binary'],
    ])
  })

  it('numbers lines on both sides', () => {
    const lines = files[0]!.hunks[0]!.lines
    expect(lines.map((l) => [l.kind, l.oldNo, l.newNo, l.text])).toEqual([
      ['ctx', 1, 1, 'fn a() {}'],
      ['del', 2, null, 'fn old() {}'],
      ['add', null, 2, 'fn new() {}'],
      ['add', null, 3, 'fn extra() {}'],
      ['ctx', 3, 4, 'fn z() {}'],
    ])
  })

  it('handles an empty diff', () => {
    expect(parseDiff('')).toEqual([])
  })
})

describe('formatReviewComment', () => {
  const lines = parseDiff(SAMPLE)[0]!.hunks[0]!.lines

  it('quotes the selected lines with their new line numbers and the checkpoint', () => {
    const msg = formatReviewComment({ path: 'src/a.rs', lines: lines.slice(2, 4), checkpoint: 'abcdef123456', comment: ' use a better name ' })
    expect(msg).toBe('Review comment on `src/a.rs`, lines 2-3 (checkpoint abcdef1):\n> +fn new() {}\n> +fn extra() {}\n\nuse a better name')
  })

  it('refers to the original numbering when only deletions are selected', () => {
    const msg = formatReviewComment({ path: 'src/a.rs', lines: lines.slice(1, 2), checkpoint: null, comment: 'why remove?' })
    expect(msg.startsWith('Review comment on `src/a.rs`, removed lines 2 of the original:\n> -fn old() {}')).toBe(true)
  })
})
