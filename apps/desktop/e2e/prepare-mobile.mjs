// Fresh data dirs for the two daemons of mobile.spec.ts (.e2e-mobile/, git-ignored).
// `ui` serves the built UI (--ui-dir dist); `remote` is the fleet instance. Each owns a git repo.
import { execFileSync } from 'node:child_process'
import { mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const which = process.argv[2]
if (which !== 'ui' && which !== 'remote') throw new Error('usage: prepare-mobile.mjs ui|remote')
const dir = join(import.meta.dirname, '..', '.e2e-mobile', which)
rmSync(dir, { recursive: true, force: true })
mkdirSync(join(dir, 'data'), { recursive: true })
const repo = join(dir, 'repo')
mkdirSync(repo, { recursive: true })
writeFileSync(join(repo, 'app.txt'), 'hello\n')
const git = (...args) => execFileSync('git', ['-c', 'user.name=E2E', '-c', 'user.email=e2e@anvil.local', ...args], { cwd: repo })
git('init', '-q', '-b', 'main')
git('add', '.')
git('commit', '-q', '-m', 'init')
