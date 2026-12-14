import type { View } from '../store'

export type Tab = 'today' | 'assistant' | 'tasks' | 'knowledge' | 'more'

export const TABS: { id: Tab; label: string; view: View }[] = [
  { id: 'today', label: 'Today', view: 'inbox' },
  { id: 'assistant', label: 'Assistant', view: 'thread' },
  { id: 'tasks', label: 'Tasks', view: 'specs' },
  { id: 'knowledge', label: 'Knowledge', view: 'knowledge' },
  { id: 'more', label: 'More', view: 'more' },
]

/** Views reached from More (and on desktop from the sidebar). */
const MORE_VIEWS: View[] = ['more', 'team', 'fleet', 'device', 'connections']

export const viewOfTab = (t: Tab): View => TABS.find((x) => x.id === t)!.view

export function tabOfView(v: View): Tab {
  if (MORE_VIEWS.includes(v)) return 'more'
  return TABS.find((x) => x.view === v)?.id ?? 'today'
}
