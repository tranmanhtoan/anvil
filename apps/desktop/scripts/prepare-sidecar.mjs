// Builds `anvild` and copies it where Tauri's `externalBin` expects it:
// src-tauri/binaries/anvild-<target-triple>[.exe]. Tauri strips the triple when bundling, so
// the app finds `anvild` next to its own executable.
//   node scripts/prepare-sidecar.mjs [--release]
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { join, resolve } from 'node:path'

const release = process.argv.includes('--release')
const repo = resolve(import.meta.dirname, '..', '..', '..')
const host = /^host: (.+)$/m.exec(execFileSync('rustc', ['-vV'], { encoding: 'utf8' }))?.[1]
if (!host) throw new Error('cannot read the host target triple from `rustc -vV`')

execFileSync('cargo', ['build', '-q', '-p', 'anvil-daemon', ...(release ? ['--release'] : [])], { cwd: repo, stdio: 'inherit' })

const ext = host.includes('windows') ? '.exe' : ''
const from = join(repo, 'target', release ? 'release' : 'debug', `anvild${ext}`)
const dir = join(import.meta.dirname, '..', 'src-tauri', 'binaries')
mkdirSync(dir, { recursive: true })
const to = join(dir, `anvild-${host}${ext}`)
copyFileSync(from, to)
console.log(`sidecar: ${to}`)
