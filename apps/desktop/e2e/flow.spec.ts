import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'

const repo = join(import.meta.dirname, '..', '.e2e', 'repo')

test.describe.configure({ mode: 'serial' })

test.beforeAll(async ({ request }) => {
  // Goes through the Vite proxy, which adds the daemon token.
  const res = await request.post('/v1/projects', { data: { name: 'demo', root_path: repo } })
  expect(res.ok()).toBeTruthy()
})

test('adds a project from the sidebar and explains a wrong path', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'Add project' }).click()
  await page.getByPlaceholder('/Users/you/dev/my-app').fill('/definitely/not/a/folder')
  await page.getByRole('button', { name: 'Add project' }).click()
  await expect(page.getByRole('alert')).toContainText('is not an existing folder')

  await page.getByPlaceholder('/Users/you/dev/my-app').fill(repo)
  await page.getByRole('button', { name: 'Add project' }).click()
  await expect(page.getByPlaceholder('/Users/you/dev/my-app')).toBeHidden()
  await expect(page.getByRole('heading', { name: 'Projects' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'demo', exact: true })).toHaveAttribute('aria-current', 'true')
  await page.getByRole('button', { name: 'Rename demo' }).click()
  await page.getByLabel('Project name').fill('Demo app')
  await expect(page.getByLabel('Project folder')).toHaveValue(/repo$/)
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('button', { name: 'Demo app', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Remove Demo app' }).click()
  await expect(page.getByText('Your folder stays as it is.')).toBeVisible()
  await page.getByRole('button', { name: 'Keep' }).click()
  await expect(page.getByRole('button', { name: 'Demo app', exact: true })).toBeVisible()
})

test('runs a spec diamond wave by wave from the Specs view', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'Specs', exact: true }).click()

  await expect(page.getByText('Wave 1')).toBeVisible()
  await expect(page.getByText('Wave 2')).toBeVisible()
  await expect(page.getByText('0/3 done')).toBeVisible()
  await expect(page.getByText('after 1, 2')).toBeVisible()

  await page.getByRole('button', { name: 'Run next wave' }).click()
  await expect(page.getByText('2/3 done')).toBeVisible()
  await expect(page.getByText('Ran 2 task(s)')).toBeVisible()

  await page.getByRole('button', { name: 'Run next wave' }).click()
  await expect(page.getByText('3/3 done')).toBeVisible()
})

test('sends a turn, shows the checkpoint, and rewinds to it', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  await page.getByRole('button', { name: 'Create' }).click()

  await page.getByPlaceholder(/What should the agent do/).fill('write:hello.txt:hi')
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByText(/turn complete · 1 file\(s\): hello.txt/)).toBeVisible()
  // The tool call line names what was touched, and the result can be opened.
  await expect(page.getByText('write_file').first()).toBeVisible()
  await expect(page.getByText('"hello.txt"')).toBeVisible()

  // Review the change and route an inline comment back to the agent.
  await page.getByRole('tab', { name: 'Changes' }).click()
  await expect(page.getByRole('heading', { name: /hello.txt/ })).toBeVisible()
  await page.getByRole('button', { pressed: false }).filter({ hasText: 'hi' }).click()
  await page.getByLabel('Review comment').fill('greet the user by name')
  await page.getByRole('button', { name: 'Send to agent' }).click()
  const bubble = page.getByText(/Review comment on `hello.txt`, lines 1/).first()
  await expect(bubble).toBeVisible()
  await expect(bubble).toContainText('> +hi')
  await expect(bubble).toContainText('greet the user by name')

  // Drag the time-machine slider back to the start and rewind there.
  const slider = page.getByLabel('Checkpoint')
  await slider.fill('0')
  await expect(page.getByTestId('checkpoint-label')).toContainText('start')
  page.once('dialog', (d) => void d.accept())
  await page.getByRole('button', { name: 'Rewind here' }).click()
  await expect(page.getByText('rewind', { exact: true })).toBeVisible()
})

test('applies the agent’s changes to the project folder after showing which files', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  await page.getByRole('button', { name: 'Create' }).click()
  await expect(page.getByRole('button', { name: 'Apply to project' })).toBeVisible()

  // Nothing to apply before the agent changed something.
  await page.getByRole('button', { name: 'Apply to project' }).click()
  await expect(page.getByRole('alert')).toContainText('Nothing to apply yet')
  await page.getByRole('button', { name: 'Dismiss' }).click()

  await page.getByPlaceholder(/What should the agent do/).fill('write:applied-by-e2e.txt:from the agent')
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByText(/turn complete · 1 file/)).toBeVisible()
  expect(existsSync(join(repo, 'applied-by-e2e.txt'))).toBe(false)

  await page.getByRole('button', { name: 'Apply to project' }).click()
  const dialog = page.getByRole('dialog', { name: 'Apply to project' })
  await expect(dialog).toContainText('Copy 1 file(s)')
  await expect(dialog).toContainText('applied-by-e2e.txt')
  await dialog.getByRole('button', { name: 'Apply' }).click()

  await expect(page.getByRole('status')).toContainText('Applied 1 file(s)')
  expect(readFileSync(join(repo, 'applied-by-e2e.txt'), 'utf8')).toBe('from the agent')
  // The session is closed afterwards.
  await expect(page.getByPlaceholder(/This session was applied/)).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Apply to project' })).toBeDisabled()
})

test('discards a session without touching the project folder', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  await page.getByRole('button', { name: 'Create' }).click()
  await page.getByPlaceholder(/What should the agent do/).fill('write:discarded-by-e2e.txt:nope')
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByText(/turn complete · 1 file/)).toBeVisible()

  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Discard session' })
  await expect(dialog).toContainText('cannot be undone')
  // "Keep it" backs out without doing anything.
  await dialog.getByRole('button', { name: 'Keep it' }).click()
  await expect(dialog).toBeHidden()

  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  await page.getByRole('button', { name: 'Discard session' }).click()
  await expect(page.getByRole('status')).toContainText('Session discarded')
  await expect(page.getByPlaceholder(/This session was applied/)).toBeDisabled()
  expect(existsSync(join(repo, 'discarded-by-e2e.txt'))).toBe(false)
})

test('forks a session from a checkpoint and carries the goal to the new agent', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  await page.getByRole('button', { name: 'Create' }).click()
  await page.getByPlaceholder(/What should the agent do/).fill('write:f.txt:x')
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByTestId('checkpoint-label')).toContainText('after turn 1')

  await page.getByRole('button', { name: 'Fork…' }).click()
  await page.getByLabel('goal for the new agent').fill('finish the job')
  await page.getByRole('button', { name: 'Create fork' }).click()

  await expect(page.getByText('Handed over from mock: finish the job')).toBeVisible()
  await expect(page.getByPlaceholder(/What should the agent do/)).toHaveValue(/handed over from mock\. Goal: finish the job[\s\S]*f\.txt/)
})

test('opens the escape-hatch terminal in the session sandbox', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  await page.getByRole('button', { name: 'Create' }).click()
  await page.getByRole('tab', { name: 'Terminal' }).click()
  await expect(page.getByText('(open)')).toBeVisible()

  await page.locator('.xterm').click()
  await page.keyboard.type('echo e2e-$((40+2)); pwd')
  await page.keyboard.press('Enter')
  await expect(page.locator('.xterm-rows')).toContainText('e2e-42')
  await expect(page.locator('.xterm-rows')).toContainText('worktrees/wt-')
})

test('approves a gated tool call from the Inbox with the keyboard', async ({ page }) => {
  await page.goto('/')
  await expect(page.getByTitle('stream open')).toBeVisible()
  await page.getByRole('button', { name: 'New session' }).click()
  const form = page.locator('aside select')
  await form.nth(1).selectOption('local')
  await form.nth(2).selectOption('low')
  await page.getByRole('button', { name: 'Create' }).click()

  await page.getByPlaceholder(/What should the agent do/).fill('create e2e.txt')
  await page.getByRole('button', { name: 'Send' }).click()

  // The write needs approval at the low tier: the Inbox badge shows it.
  const inbox = page.getByRole('button', { name: /^Inbox/ })
  await expect(inbox).toContainText('1')

  // Jump with the palette, then approve with `a`.
  await page.keyboard.press('Control+k')
  await page.getByPlaceholder('Go to…').fill('inbox')
  await page.keyboard.press('Enter')
  await expect(page.getByText('write_file', { exact: true })).toBeVisible()
  await expect(page.getByText('e2e.txt').first()).toBeVisible()
  await page.keyboard.press('a')
  await expect(page.getByText('Nothing is waiting')).toBeVisible()

  // The turn resumes and the agent finishes.
  await page.getByRole('button', { name: /local/ }).first().click()
  await expect(page.getByText('wrote e2e.txt', { exact: true })).toBeVisible()

  // The dock shows the tokens the scripted model reported (2 calls x 1 in, 1 out).
  await expect(page.getByText('2 in · 2 out')).toBeVisible()
})
