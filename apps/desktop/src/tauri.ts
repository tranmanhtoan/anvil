import { setBase, setToken } from './api'
import type { Approval } from './api'

/** True inside the Tauri shell (the webview injects this global). */
export const inTauri = (): boolean => '__TAURI_INTERNALS__' in window

/** In the shell the UI is served from `tauri://localhost`, so it needs the daemon's absolute
 *  URL and token, which the shell provides (starting `anvild` first if needed). */
export async function bootstrapTauri(): Promise<void> {
  if (!inTauri()) return
  const { invoke } = await import('@tauri-apps/api/core')
  const info = await invoke<{ base_url: string; token: string }>('daemon_info')
  setBase(info.base_url)
  setToken(info.token)
}

/** Desktop notification for an approval request; a no-op in the browser. */
export async function notifyApproval(a: Approval): Promise<void> {
  if (!inTauri()) return
  try {
    const n = await import('@tauri-apps/plugin-notification')
    if (!(await n.isPermissionGranted()) && (await n.requestPermission()) !== 'granted') return
    n.sendNotification({ title: 'Anvil needs your approval', body: `${a.tool_name}: ${a.subject}`.slice(0, 200) })
  } catch {
    // Notifications are a convenience; the Inbox still shows the request.
  }
}
