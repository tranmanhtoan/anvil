import { useCallback, useEffect, useState } from 'react'
import { type TokenInfo, type TokenScope, api } from '../api'
import { type View, useStore } from '../store'
import { Badge, Button, Field, Icon, type IconName, selectClass } from '../ui'

const LINKS: { view: View; label: string; icon: IconName; note: string }[] = [
  { view: 'team', label: 'Team', icon: 'route', note: 'Engines, roles and health' },
  { view: 'fleet', label: 'Fleet', icon: 'anvil', note: 'Other Anvil daemons' },
  { view: 'device', label: 'Device', icon: 'wrench', note: 'Model tier of this machine' },
  { view: 'connections', label: 'Connections', icon: 'wrench', note: 'MCP servers' },
]

/** API tokens: create one for a phone (shown once), list, revoke. Admin only. */
function Tokens() {
  const setError = useStore((s) => s.setError)
  const [tokens, setTokens] = useState<TokenInfo[]>([])
  const [label, setLabel] = useState('')
  const [scope, setScope] = useState<TokenScope>('viewer')
  const [fresh, setFresh] = useState<string | null>(null)
  const load = useCallback(() => api.tokens().then(setTokens).catch((e: Error) => setError(e.message)), [setError])
  useEffect(() => void load(), [load])
  const create = async () => {
    try {
      setFresh((await api.createToken(label.trim(), scope)).token)
      setLabel('')
      void load()
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <section aria-label="Tokens" className="space-y-2.5 rounded-xl border border-line bg-surface p-4 text-[13px]">
      <h2 className="text-[11px] font-semibold uppercase tracking-wider text-ink-3">Tokens</h2>
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          void create()
        }}
      >
        <Field label="Label">
          <input className={selectClass} value={label} onChange={(e) => setLabel(e.target.value)} placeholder="my phone" />
        </Field>
        <Field label="Scope">
          <select className={selectClass} value={scope} onChange={(e) => setScope(e.target.value as TokenScope)}>
            <option value="viewer">viewer (read only)</option>
            <option value="admin">admin</option>
          </select>
        </Field>
        <Button size="sm" type="submit" disabled={!label.trim()}>
          Create token
        </Button>
      </form>
      {fresh && (
        <p role="status" className="rounded-lg bg-warn-soft p-2 text-ink">
          Copy it now, it is not shown again: <code className="mono break-all">{fresh}</code>
        </p>
      )}
      <ul className="space-y-1">
        {tokens.map((t) => (
          <li key={t.id} className="flex items-center gap-2">
            <span className="font-medium">{t.label}</span>
            <Badge tone={t.scope === 'admin' ? 'warn' : 'neutral'}>{t.scope}</Badge>
            {t.revoked_at ? (
              <span className="text-ink-3">revoked</span>
            ) : (
              <Button size="sm" tone="quiet" className="ml-auto" onClick={() => void api.revokeToken(t.id).then(load)}>
                Revoke
              </Button>
            )}
          </li>
        ))}
      </ul>
    </section>
  )
}

export function More() {
  const { setView, scope } = useStore()
  return (
    <div className="mx-auto max-w-3xl space-y-4 px-4 py-6 sm:px-8">
      <header>
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">More</h1>
        {scope && <p className="mt-0.5 text-[13.5px] text-ink-3">Signed in with a {scope} token.</p>}
      </header>
      <ul className="divide-y divide-line rounded-xl border border-line bg-surface">
        {LINKS.map((l) => (
          <li key={l.view}>
            <button onClick={() => setView(l.view)} style={{ minHeight: 44 }} className="flex w-full items-center gap-3 px-4 py-2.5 text-left">
              <Icon name={l.icon} size={16} className="text-ink-3" />
              <span className="font-medium text-ink">{l.label}</span>
              <span className="text-[12.5px] text-ink-3">{l.note}</span>
              <Icon name="chevron" size={14} className="ml-auto text-ink-3" />
            </button>
          </li>
        ))}
      </ul>
      {scope === 'admin' && <Tokens />}
    </div>
  )
}
