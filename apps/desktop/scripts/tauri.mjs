// `pnpm tauri <args>`: prepare the anvild sidecar first (release for `build`, debug otherwise).
import { execFileSync } from 'node:child_process'

const args = process.argv.slice(2)
const sidecar = args[0] === 'build' && !args.includes('--debug') ? ['--release'] : []
execFileSync('node', ['scripts/prepare-sidecar.mjs', ...sidecar], { stdio: 'inherit' })
execFileSync('pnpm', ['exec', 'tauri', ...args], { stdio: 'inherit' })
