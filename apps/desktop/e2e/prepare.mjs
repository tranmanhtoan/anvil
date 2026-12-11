// Builds the throwaway project and data dir the E2E daemon runs on (.e2e/, git-ignored).
import { execFileSync } from 'node:child_process'
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const root = join(import.meta.dirname, '..', '.e2e')
const repo = join(root, 'repo')
rmSync(root, { recursive: true, force: true })
mkdirSync(join(repo, '.kiro/specs/demo'), { recursive: true })
mkdirSync(join(root, 'data'), { recursive: true })

writeFileSync(join(repo, 'app.txt'), 'hello\n')
writeFileSync(
  join(repo, '.kiro/specs/demo/tasks.md'),
  [
    '# Demo',
    '- [ ] `1` write:a.txt:A',
    '- [ ] `2` write:b.txt:B',
    '- [ ] `3` write:c.txt:C depends_on: [1, 2]',
    '',
  ].join('\n'),
)
const git = (...args) => execFileSync('git', ['-c', 'user.name=E2E', '-c', 'user.email=e2e@anvil.local', ...args], { cwd: repo })
git('init', '-q', '-b', 'main')
git('add', '.')
git('commit', '-q', '-m', 'init')
