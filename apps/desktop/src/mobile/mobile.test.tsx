import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { BottomTabs } from './BottomTabs'
import { TABS, tabOfView, viewOfTab } from './tabs'
import { type MediaLike, mediaStore } from './useIsMobile'

function fakeMedia(matches: boolean) {
  const listeners = new Set<() => void>()
  const mql: MediaLike & { set: (m: boolean) => void; count: () => number } = {
    matches,
    addEventListener: (_t, cb) => listeners.add(cb),
    removeEventListener: (_t, cb) => listeners.delete(cb),
    set(m) {
      this.matches = m
      for (const l of listeners) l()
    },
    count: () => listeners.size,
  }
  return mql
}

describe('useIsMobile store', () => {
  it('follows matchMedia changes and unsubscribes', () => {
    const mql = fakeMedia(false)
    const store = mediaStore(mql)
    const seen: boolean[] = []
    const off = store.subscribe(() => seen.push(store.get()))
    expect(store.get()).toBe(false)
    mql.set(true)
    mql.set(false)
    expect(seen).toEqual([true, false])
    off()
    expect(mql.count()).toBe(0)
  })
  it('is false without matchMedia', () => {
    expect(mediaStore(null).get()).toBe(false)
  })
})

describe('tabs', () => {
  it('maps every tab to a view and back', () => {
    expect(TABS.map((t) => [t.id, viewOfTab(t.id)])).toEqual([
      ['today', 'inbox'],
      ['assistant', 'thread'],
      ['tasks', 'specs'],
      ['knowledge', 'knowledge'],
      ['more', 'more'],
    ])
    for (const t of TABS) expect(tabOfView(t.view)).toBe(t.id)
    for (const v of ['team', 'fleet', 'device', 'connections'] as const) expect(tabOfView(v)).toBe('more')
  })
})

describe('BottomTabs', () => {
  it('renders five labelled tabs in a tablist with the active one selected', () => {
    const html = renderToStaticMarkup(<BottomTabs active="tasks" onSelect={() => {}} disabled={['assistant']} />)
    expect(html.match(/role="tablist"/g)).toHaveLength(1)
    expect(html.match(/role="tab"/g)).toHaveLength(5)
    for (const label of ['Today', 'Assistant', 'Tasks', 'Knowledge', 'More']) expect(html).toContain(`${label}</button>`)
    expect(html.match(/aria-selected="true"/g)).toHaveLength(1)
    expect(html).toMatch(/aria-selected="true"[^>]*>.*?Tasks<\/button>/)
    expect(html).toMatch(/disabled=""[^>]*title="needs an admin token"/)
    expect(html).toContain('min-height:44px')
  })
})
