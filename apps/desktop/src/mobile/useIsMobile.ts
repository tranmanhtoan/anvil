import { useSyncExternalStore } from 'react'

export const MOBILE_QUERY = '(max-width: 767px)'

/** The minimal part of `MediaQueryList` the hook needs (so tests can pass a fake). */
export interface MediaLike {
  matches: boolean
  addEventListener: (type: 'change', cb: () => void) => void
  removeEventListener: (type: 'change', cb: () => void) => void
}

/** A subscribable view of one media query. */
export function mediaStore(mql: MediaLike | null) {
  return {
    get: () => mql?.matches ?? false,
    subscribe: (cb: () => void) => {
      mql?.addEventListener('change', cb)
      return () => mql?.removeEventListener('change', cb)
    },
  }
}

const query = (): MediaLike | null =>
  typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia(MOBILE_QUERY) : null

let shared: ReturnType<typeof mediaStore> | null = null

/** True below 768 px; follows window resizes and rotation. */
export function useIsMobile(): boolean {
  shared ??= mediaStore(query())
  return useSyncExternalStore(shared.subscribe, shared.get, () => false)
}
