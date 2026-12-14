// AC 21: the phone layout, viewer vs admin tokens, and a fleet flow, against daemons that serve
// the built UI themselves (`--ui-dir dist`, no Vite proxy). Engines: `mock` and the scripted
// `local` model only.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { type APIRequestContext, type Page, expect, test } from '@playwright/test'
import { REMOTE_DAEMON, UI_DAEMON } from './ports'

const UI = `http://127.0.0.1:${UI_DAEMON}`
const REMOTE = `http://127.0.0.1:${REMOTE_DAEMON}`
const dir = join(import.meta.dirname, '..', '.e2e-mobile')
const tokenOf = (which: 'ui' | 'remote') => readFileSync(join(dir, which, 'data', 'daemon.token'), 'utf8').trim()
const auth = (token: string) => ({ authorization: `Bearer ${token}` })
const TABS = ['Today', 'Assistant', 'Tasks', 'Knowledge', 'More']
const PHONE = { width: 390, height: 844 }
const DESKTOP = { width: 1280, height: 800 }

test.describe.configure({ mode: 'serial' })
test.use({ baseURL: UI })

async function login(page: Page, token: string) {
  await page.goto('/')
  await page.getByLabel('Token').fill(token)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page.getByRole('heading', { name: 'Inbox' })).toBeVisible()
}

/** A project, a `local` session at the low tier and a turn that stops at a write approval. */
async function pendingApproval(request: APIRequestContext, base: string, which: 'ui' | 'remote') {
  const headers = auth(tokenOf(which))
  const project = await (
    await request.post(`${base}/v1/projects`, { headers, data: { name: which, root_path: join(dir, which, 'repo') } })
  ).json()
  const session = await (
    await request.post(`${base}/v1/sessions`, {
      headers,
      data: { project_id: project.id, engine_id: 'local', autonomy_tier: 'low' },
    })
  ).json()
  // The turn waits for the approval; it is resolved later in the test.
  void request
    .post(`${base}/v1/sessions/${session.id}/turn`, { headers, data: { prompt: 'create e2e.txt' }, timeout: 60_000 })
    .catch(() => {})
  await expect
    .poll(async () => (await (await request.get(`${base}/v1/approvals?status=pending`, { headers })).json()).approvals.length)
    .toBeGreaterThan(0)
  return session.id as string
}

test('a phone shows five labelled tabs that navigate, a desktop shows none', async ({ page }) => {
  await page.setViewportSize(PHONE)
  await login(page, tokenOf('ui'))
  const bar = page.getByRole('tablist', { name: 'Sections' })
  await expect(bar.getByRole('tab')).toHaveCount(5)
  // No project exists yet in this daemon, so Tasks shows the Specs empty state instead of its heading.
  const headings: Record<string, string> = { Today: 'Inbox', Knowledge: 'Knowledge', More: 'More' }
  for (const name of TABS) {
    const tab = bar.getByRole('tab', { name })
    await expect(tab).toBeVisible()
    expect((await tab.boundingBox())!.height).toBeGreaterThanOrEqual(44)
    await tab.click()
    await expect(tab).toHaveAttribute('aria-selected', 'true')
    const h = headings[name]
    if (h) await expect(page.getByRole('heading', { name: h, exact: true })).toBeVisible()
    if (name === 'Tasks') await expect(page.getByText('No project yet.', { exact: false })).toBeVisible()
  }
  await bar.getByRole('tab', { name: 'More' }).click()
  await page.getByRole('button', { name: /Team/ }).click()
  await expect(page.getByRole('heading', { name: 'Team', exact: true })).toBeVisible()
  await expect(bar.getByRole('tab', { name: 'More' })).toHaveAttribute('aria-selected', 'true')

  await page.setViewportSize(DESKTOP)
  await expect(page.getByRole('tablist', { name: 'Sections' })).toHaveCount(0)
  await expect(page.getByRole('navigation', { name: 'Main' })).toBeVisible()
})

test('a viewer token is read-only and an admin token can act', async ({ page, request }) => {
  const sessionId = await pendingApproval(request, UI, 'ui')
  const made = await (
    await request.post(`${UI}/v1/auth/tokens`, { headers: auth(tokenOf('ui')), data: { label: 'phone', scope: 'viewer' } })
  ).json()

  await page.setViewportSize(PHONE)
  await login(page, made.token)
  const bar = page.getByRole('tablist', { name: 'Sections' })
  for (const name of TABS) await expect(bar.getByRole('tab', { name })).toBeVisible()
  await expect(bar.getByRole('tab', { name: 'Assistant' })).toBeDisabled()
  await expect(page.getByText('write_file', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Approve' })).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Deny' })).toBeDisabled()
  for (const name of ['Tasks', 'Knowledge', 'More']) {
    await bar.getByRole('tab', { name }).click()
    await expect(bar.getByRole('tab', { name })).toHaveAttribute('aria-selected', 'true')
  }
  // Rollback lives in the session dock on the desktop layout.
  await page.setViewportSize(DESKTOP)
  await page.getByRole('button', { name: new RegExp(`local.*${sessionId.slice(-6)}`) }).click()
  await expect(page.getByRole('button', { name: 'Rewind here' })).toBeDisabled()

  // The admin token enables the same controls.
  await page.evaluate(() => sessionStorage.clear())
  await page.setViewportSize(PHONE)
  await login(page, tokenOf('ui'))
  await expect(page.getByRole('tablist', { name: 'Sections' }).getByRole('tab', { name: 'Assistant' })).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled()
  await page.getByRole('button', { name: 'Approve' }).click()
  await expect(page.getByText('Nothing is waiting')).toBeVisible()
})

test('fleet: add a second daemon, list its sessions, approve a gate and roll back', async ({ page, request }) => {
  const sessionId = await pendingApproval(request, REMOTE, 'remote')
  await page.setViewportSize(DESKTOP)
  await login(page, tokenOf('ui'))
  await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: 'Fleet' }).click()
  const form = page.getByRole('form', { name: 'Add instance' })
  await form.getByLabel('Name').fill('remote')
  await form.getByLabel('URL').fill(REMOTE)
  await form.getByLabel('Token of that daemon').fill(tokenOf('remote'))
  await form.getByRole('button', { name: 'Add instance' }).click()
  await expect(form.getByLabel('Token of that daemon')).toHaveValue('')
  await page.getByRole('button', { name: 'remote', exact: true }).click()

  const waiting = page.getByRole('region', { name: 'Waiting approvals' })
  await expect(waiting.getByText('write_file')).toBeVisible()
  await waiting.getByRole('button', { name: 'Approve' }).click()
  await expect(waiting.getByText('Nothing is waiting')).toBeVisible()
  // The turn finishes on the remote once approved.
  const headers = auth(tokenOf('remote'))
  await expect
    .poll(async () => (await (await request.get(`${REMOTE}/v1/sessions`, { headers })).json())[0]?.status)
    .not.toBe('running')

  const sessions = page.getByRole('region', { name: 'Remote sessions' })
  await sessions.getByRole('button', { name: new RegExp(sessionId.slice(-6)) }).click()
  // Option 0 is the placeholder; option 1 is the session's start.
  await page.getByLabel('Checkpoint').selectOption({ index: 1 })
  await page.getByRole('button', { name: 'Roll back' }).click()
  await expect
    .poll(async () => {
      const events = await (await request.get(`${REMOTE}/v1/sessions/${sessionId}/events`, { headers })).json()
      return events.some((e: { kind: string }) => e.kind === 'rewind')
    })
    .toBe(true)
  // The page never received the remote token.
  expect(await page.content()).not.toContain(tokenOf('remote'))
})
