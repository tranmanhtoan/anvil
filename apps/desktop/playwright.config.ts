import { defineConfig } from '@playwright/test'

const DAEMON = 7790
const MODEL = 7791
const UI = 5190

// The daemon, a scripted model server and the Vite dev server run for the whole suite.
// Build the daemon first (`pnpm e2e` does): cargo build -p anvil-daemon.
export default defineConfig({
  testDir: 'e2e',
  testMatch: '*.spec.ts',
  fullyParallel: false,
  workers: 1,
  timeout: 30_000,
  use: { baseURL: `http://127.0.0.1:${UI}`, trace: 'retain-on-failure' },
  webServer: [
    {
      command: `node e2e/prepare.mjs && ../../target/debug/anvild --bind 127.0.0.1:${DAEMON} --data-dir .e2e/data --adapters-dir ../../adapters`,
      url: `http://127.0.0.1:${DAEMON}/v1/health`,
      env: {
        ANVIL_LOCAL_BASE_URL: `http://127.0.0.1:${MODEL}/v1`,
        ANVIL_LOCAL_MODEL: 'fake-model',
        ANVIL_TERMINAL_SHELL: '/bin/sh',
      },
      reuseExistingServer: false,
      timeout: 60_000,
    },
    {
      command: 'node e2e/fake-model.mjs',
      url: `http://127.0.0.1:${MODEL}/v1/models`,
      env: { FAKE_MODEL_PORT: String(MODEL) },
      reuseExistingServer: false,
    },
    {
      command: 'pnpm exec vite --host 127.0.0.1 --strictPort',
      url: `http://127.0.0.1:${UI}`,
      env: { ANVIL_UI_PORT: String(UI), ANVIL_DAEMON_URL: `http://127.0.0.1:${DAEMON}`, ANVIL_DATA_DIR: '.e2e/data' },
      reuseExistingServer: false,
    },
  ],
})
