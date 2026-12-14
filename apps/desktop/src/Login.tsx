import { useState } from 'react'
import { setToken } from './api'
import { useStore } from './store'
import { Button, Field, Icon, selectClass } from './ui'

/** Shown when the daemon refuses the stored token (or there is none), e.g. on a phone. */
export function Login() {
  const loadScope = useStore((s) => s.loadScope)
  const [token, setValue] = useState('')
  const [remember, setRemember] = useState(false)
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  const submit = async () => {
    setBusy(true)
    setToken(token, remember)
    setValue('')
    await loadScope()
    setBusy(false)
    const ok = !useStore.getState().needsLogin
    setFailed(!ok)
    if (ok) window.location.reload()
  }
  return (
    <div className="grid min-h-full place-items-center bg-canvas px-4 py-10">
      <form
        aria-label="Sign in"
        className="w-full max-w-sm space-y-3 rounded-2xl border border-line bg-surface p-5"
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
      >
        <p className="flex items-center gap-2 text-[17px] font-bold">
          <Icon name="anvil" size={18} /> Sign in to Anvil
        </p>
        <p className="text-[13px] leading-relaxed text-ink-2">
          A <b>viewer</b> token shows sessions, tasks and knowledge read-only. An <b>admin</b> token is needed to approve,
          reject, roll back or ask. Create one with <code className="mono">anvil token create</code>.
        </p>
        <Field label="Token">
          <input type="password" autoComplete="off" className={`${selectClass} mono`} value={token} onChange={(e) => setValue(e.target.value)} />
        </Field>
        <label className="flex items-center gap-2 text-[12.5px] text-ink-2">
          <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
          Remember on this device
        </label>
        {failed && <p role="alert" className="text-[13px] text-bad">That token was not accepted.</p>}
        <Button tone="primary" type="submit" className="w-full" disabled={!token.trim() || busy}>
          Sign in
        </Button>
      </form>
    </div>
  )
}
