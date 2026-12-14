import { Icon, type IconName } from '../ui'
import { TABS, type Tab } from './tabs'

const ICONS: Record<Tab, IconName> = {
  today: 'inbox',
  assistant: 'chat',
  tasks: 'route',
  knowledge: 'search',
  more: 'wrench',
}

/** Fixed bottom navigation for phones. `disabled` tabs stay visible (a viewer token cannot
 *  use the Assistant) and say why in their title. */
export function BottomTabs({
  active,
  onSelect,
  disabled = [],
  badge,
}: {
  active: Tab
  onSelect: (t: Tab) => void
  disabled?: Tab[]
  badge?: Partial<Record<Tab, number>>
}) {
  return (
    <nav
      role="tablist"
      aria-label="Sections"
      className="fixed inset-x-0 bottom-0 z-30 flex border-t border-line bg-surface"
      style={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
    >
      {TABS.map((t) => {
        const selected = t.id === active
        const off = disabled.includes(t.id)
        const count = badge?.[t.id]
        return (
          <button
            key={t.id}
            role="tab"
            aria-selected={selected}
            disabled={off}
            title={off ? 'needs an admin token' : undefined}
            onClick={() => onSelect(t.id)}
            style={{ minHeight: 44 }}
            className={`relative flex flex-1 flex-col items-center justify-center gap-0.5 py-1.5 text-[11px] font-medium disabled:opacity-45 ${
              selected ? 'text-ink' : 'text-ink-3'
            }`}
          >
            <Icon name={ICONS[t.id]} size={18} />
            {t.label}
            {count ? (
              <span className="num absolute right-[22%] top-1 rounded-full bg-warn-soft px-1 text-[10px] leading-4 text-warn">
                {count}
              </span>
            ) : null}
          </button>
        )
      })}
    </nav>
  )
}
