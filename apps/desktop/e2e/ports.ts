/** Ports of the E2E servers, shared by playwright.config.ts and the specs. */
export const DAEMON = 7790
export const MODEL = 7791
export const UI = 5190
/** mobile.spec.ts: a daemon serving the built UI (`pnpm build` first) and a fleet remote. */
export const UI_DAEMON = 7792
export const REMOTE_DAEMON = 7793
