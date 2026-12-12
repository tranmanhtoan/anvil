import { useCallback, useEffect, useState } from 'react'
import { type McpOverview, api } from '../api'
import { useStore } from '../store'
import { inTauri } from '../tauri'
import { Badge, Button, Field, Icon, selectClass } from '../ui'

const ATLASSIAN = { name: 'atlassian', url: 'https://mcp.atlassian.com/v2/mcp' }

/** MCP servers the agents may use through Anvil's gateway. Every call to one of their tools
 *  waits in the Inbox unless the tool is allowed for good here. */
export function Connections() {
  const setError = useStore((s) => s.setError)
  const [data, setData] = useState<McpOverview | null>(null)
  const [name, setName] = useState('')
  const [url, setUrl] = useState('')
  const [waiting, setWaiting] = useState<{ server: string; link: string } | null>(null)

  const load = useCallback(async () => {
    try {
      setData(await api.mcp())
    } catch (e) {
      setError((e as Error).message)
    }
  }, [setError])
  useEffect(() => void load(), [load])

  // While a sign-in is open in the browser, check every 2 s whether it finished (5 min max).
  useEffect(() => {
    if (!waiting) return
    const started = Date.now()
    const t = setInterval(async () => {
      const d = await api.mcp().catch(() => null)
      if (d) setData(d)
      const done = d?.servers.find((s) => s.name === waiting.server)?.signed_in
      if (done || Date.now() - started > 300_000) {
        setWaiting(null)
        clearInterval(t)
      }
    }, 2000)
    return () => clearInterval(t)
  }, [waiting])

  const run = async (f: () => Promise<McpOverview>) => {
    try {
      setData(await f())
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const add = async (n: string, u: string) => {
    await run(() => api.addMcpServer(n, u))
    setName('')
    setUrl('')
  }
  const signIn = async (server: string) => {
    try {
      const desktop = inTauri()
      const { authorize_url } = await api.mcpLogin(server, desktop)
      if (!desktop) window.open(authorize_url, '_blank', 'noopener')
      setWaiting({ server, link: authorize_url })
    } catch (e) {
      setError((e as Error).message)
    }
  }

  const hasAtlassian = data?.servers.some((s) => s.name === ATLASSIAN.name)
  return (
    <div className="mx-auto max-w-3xl px-8 py-8">
      <header className="mb-6">
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Connections</h1>
        <p className="mt-0.5 text-[13.5px] text-ink-3">
          Services the agents can use (MCP). Every action asks you first in the Inbox, unless you allowed that action for good.
        </p>
      </header>

      <section aria-label="Servers" className="space-y-3">
        {data?.servers.length === 0 && (
          <div className="rounded-2xl border border-line bg-surface px-6 py-8 text-center shadow-card">
            <p className="text-[15px] font-semibold text-ink">No services connected</p>
            <p className="mx-auto mt-1 max-w-sm text-[13px] text-ink-3">Connect Jira and Confluence with Atlassian's official MCP server.</p>
          </div>
        )}
        {data?.servers.map((s) => (
          <div key={s.name} data-testid="mcp-server" className="rounded-xl border border-line bg-surface p-4 shadow-card">
            <div className="flex flex-wrap items-center gap-3">
              <Icon name="route" size={18} />
              <span className="text-[14.5px] font-semibold">{s.name}</span>
              <span className="mono min-w-0 flex-1 truncate text-xs text-ink-3">{s.url}</span>
              <Badge tone={s.signed_in ? 'good' : 'warn'}>{s.signed_in ? 'signed in' : 'not signed in'}</Badge>
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
              {s.signed_in ? (
                <Button size="sm" onClick={() => void run(() => api.mcpLogout(s.name))}>Sign out</Button>
              ) : (
                <Button size="sm" tone="primary" onClick={() => void signIn(s.name)}>Sign in</Button>
              )}
              <Button size="sm" tone="danger" icon="trash" onClick={() => void run(() => api.removeMcpServer(s.name))}>Remove</Button>
            </div>
            {waiting?.server === s.name && (
              <p className="mt-3 text-[13px] text-ink-2">
                Finish the sign-in in your browser. If no page opened,{' '}
                <a className="underline" href={waiting.link} target="_blank" rel="noopener noreferrer">open it here</a>.
              </p>
            )}
          </div>
        ))}
      </section>

      <section aria-label="Add a server" className="mt-6 rounded-xl border border-line bg-canvas p-4">
        {!hasAtlassian && (
          <Button tone="primary" icon="plus" onClick={() => void add(ATLASSIAN.name, ATLASSIAN.url)}>
            Add Atlassian (Jira, Confluence)
          </Button>
        )}
        <form
          className="mt-3 flex flex-wrap items-end gap-3"
          onSubmit={(e) => {
            e.preventDefault()
            void add(name.trim(), url.trim())
          }}
        >
          <div className="w-40">
            <Field label="Name">
              <input value={name} onChange={(e) => setName(e.target.value)} placeholder="github" className={selectClass} />
            </Field>
          </div>
          <div className="min-w-64 flex-1">
            <Field label="Server URL (https)">
              <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://…/mcp" className={selectClass} />
            </Field>
          </div>
          <Button type="submit" disabled={!name.trim() || !url.trim()}>Add server</Button>
        </form>
      </section>

      <section aria-label="Allowed for good" className="mt-8">
        <h2 className="mb-2 text-[14px] font-semibold text-ink">Allowed without asking</h2>
        {data && data.always_allowed.length === 0 ? (
          <p className="text-[13px] text-ink-3">Nothing. Every service action asks you first.</p>
        ) : (
          <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface shadow-card">
            {data?.always_allowed.map((t) => (
              <li key={t} className="flex items-center gap-3 px-4 py-2.5">
                <span className="mono flex-1 text-[13px]">{t}</span>
                <Button size="sm" tone="quiet" onClick={() => void run(() => api.forgetMcpTool(t))}>Ask again</Button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  )
}
