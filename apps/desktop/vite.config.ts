import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vitest/config'

/** Same default as `anvil_protocol::default_data_dir()`. */
function dataDir(): string {
  if (process.env.ANVIL_DATA_DIR) return process.env.ANVIL_DATA_DIR
  if (process.platform === 'win32') return join(process.env.LOCALAPPDATA ?? homedir(), 'anvil')
  if (process.platform === 'darwin') return join(homedir(), 'Library', 'Application Support', 'anvil')
  return join(process.env.XDG_DATA_HOME ?? join(homedir(), '.local', 'share'), 'anvil')
}

function daemonToken(): string | undefined {
  try {
    return readFileSync(join(dataDir(), 'daemon.token'), 'utf8').trim() || undefined
  } catch {
    return undefined
  }
}

const daemon = process.env.ANVIL_DAEMON_URL ?? 'http://127.0.0.1:7700'

// In dev the proxy adds the bearer token from daemon.token, so the browser never sees it and
// the daemon needs no extra CORS origin. Start the daemon first (`anvil health` does it).
export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    port: Number(process.env.ANVIL_UI_PORT ?? 5173),
    proxy: {
      '/v1': {
        target: daemon,
        changeOrigin: true,
        ws: true,
        configure: (proxy) => {
          proxy.on('proxyReq', (req) => {
            const token = daemonToken()
            if (token) req.setHeader('authorization', `Bearer ${token}`)
          })
          // The terminal socket checks Origin against the daemon's own allowlist.
          proxy.on('proxyReqWs', (req) => {
            const token = daemonToken()
            if (token) req.setHeader('authorization', `Bearer ${token}`)
            req.setHeader('origin', daemon)
          })
        },
      },
    },
  },
  test: { environment: 'node', include: ['src/**/*.test.ts', 'src/**/*.test.tsx'] },
})
