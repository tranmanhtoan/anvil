import type { ReactNode } from 'react'
import { BottomTabs } from './mobile/BottomTabs'
import { tabOfView, viewOfTab } from './mobile/tabs'
import { useIsMobile } from './mobile/useIsMobile'
import { pendingApprovals, useStore } from './store'
import { Field, selectClass } from './ui'

/** Desktop: sidebar plus main. Phone (< 768 px): main plus a fixed bottom tab bar. */
export function Shell({ sidebar, children }: { sidebar: ReactNode; children: ReactNode }) {
  const mobile = useIsMobile()
  const store = useStore()
  if (!mobile) {
    return (
      <div className="flex h-full bg-canvas">
        {sidebar}
        {children}
      </div>
    )
  }
  const viewer = store.scope === 'viewer'
  const sessions = Object.values(store.sessions).sort((a, b) => b.created_at.localeCompare(a.created_at))
  return (
    <div className="flex h-full flex-col bg-canvas pb-16">
      {store.view === 'thread' && sessions.length > 0 && (
        <div className="border-b border-line bg-surface px-3 py-2">
          <Field label="Session">
            <select
              className={selectClass}
              value={store.selectedSessionId ?? ''}
              onChange={(e) => store.openSession(e.target.value)}
            >
              <option value="">Pick a session</option>
              {sessions.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.engine_id} · {s.id.slice(-6)}
                </option>
              ))}
            </select>
          </Field>
        </div>
      )}
      {children}
      <BottomTabs
        active={tabOfView(store.view)}
        onSelect={(t) => store.setView(viewOfTab(t))}
        disabled={viewer ? ['assistant'] : []}
        badge={{ today: pendingApprovals(store).length }}
      />
    </div>
  )
}
