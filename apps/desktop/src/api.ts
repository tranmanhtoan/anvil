// Types mirror the JSON of `anvil-protocol` (snake_case, enums as snake_case strings).

export type SessionStatus = 'idle' | 'running' | 'needs_attention' | 'paused' | 'failed' | 'done'
export type AutonomyTier = 'read_only' | 'low' | 'medium' | 'high'
export type SpecWaveState = 'pending' | 'queued' | 'running' | 'verifying' | 'done' | 'blocked'
export type EventKind =
  | 'turn_start' | 'text_delta' | 'tool_call' | 'tool_result' | 'turn_complete' | 'handoff'
  | 'rewind' | 'approval_requested' | 'approval_resolved' | 'budget_warning' | 'error'
  | 'failover' | 'model_switch'

export interface Project { id: string; name: string; root_path: string; default_branch: string; created_at: string }

export interface Session {
  id: string
  project_id: string
  parent_session_id: string | null
  engine_id: string
  worktree_path: string
  autonomy_tier: AutonomyTier
  status: SessionStatus
  budget_limit_usd: number | null
  spent_usd: number
  created_at: string
}

export interface McpServerView { name: string; url: string; signed_in: boolean }
export interface McpOverview { servers: McpServerView[]; always_allowed: string[] }
export interface DiskUsage { worktree_bytes: number; shadow_bytes: number; free_bytes: number | null }
export interface SessionEvent {
  seq: number
  session_id: string
  kind: EventKind
  payload: Record<string, unknown>
  shadow_sha: string | null
  created_at: string
}

export interface Approval {
  id: string
  session_id: string
  tool_name: string
  category: string
  subject: string
  status: 'pending' | 'approved' | 'denied'
  note: string | null
  created_at: string
  resolved_at: string | null
}

export interface HandoffPacket {
  source_session_id: string
  source_engine_id: string
  goal: string
  files: string[]
  diff_summary: string
  invariants: string[]
  dead_ends: string[]
  shadow_sha: string | null
}

export interface AdapterInfo { id: string; display_name: string; transport: string }

export interface SpecTaskView {
  key: string
  title: string
  wave: number
  depends_on: string[]
  state: SpecWaveState
  engine_id: string | null
  session_id: string | null
}
export interface SpecView { id: string; spec_path: string; tasks: SpecTaskView[]; wave_count: number; requirement_count: number; has_design: boolean }
export interface SpecsResponse { project_id: string; specs: SpecView[]; issues: { spec_id: string; message: string }[] }
export interface TaskRunReport { key: string; round: number; session_id: string | null; state: SpecWaveState; error: string | null }
export interface RunWaveResponse { spec_id: string; runs: TaskRunReport[]; remaining: number }

/** Frames of `GET /v1/stream` (AG-UI). */
export type Frame =
  | { type: 'STATE_SNAPSHOT'; projects: Project[]; sessions: Session[] }
  | { type: 'SESSION_CREATED'; session: Session }
  | { type: 'SESSION_EVENT'; event: SessionEvent }
  | { type: 'SESSION_STATUS_CHANGED'; session_id: string; status: SessionStatus }
  | { type: 'APPROVAL_REQUESTED'; approval: Approval }
  | { type: 'APPROVAL_RESOLVED'; approval: Approval }
  | { type: 'PREFLIGHT_UPDATED'; report: unknown }
  | { type: 'HEARTBEAT'; ts: string }

const TOKEN_KEY = 'anvil.token'

/** Daemon origin. Empty in the browser (same origin, via the dev proxy); absolute in the Tauri shell. */
let base = ''
export const setBase = (url: string) => { base = url.replace(/\/$/, '') }

/** Needed only when the UI is not served through the dev proxy (which injects the token). */
export const getToken = (): string | null => localStorage.getItem(TOKEN_KEY)
export const setToken = (t: string) => localStorage.setItem(TOKEN_KEY, t.trim())

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
  }
}

async function call<T>(path: string, init?: { method?: string; body?: unknown }): Promise<T> {
  const headers: Record<string, string> = {}
  const token = getToken()
  if (token) headers.authorization = `Bearer ${token}`
  if (init?.body !== undefined) headers['content-type'] = 'application/json'
  const res = await fetch(base + path, {
    method: init?.method ?? (init?.body !== undefined ? 'POST' : 'GET'),
    headers,
    body: init?.body === undefined ? undefined : JSON.stringify(init.body),
  })
  if (!res.ok) {
    const body = (await res.json().catch(() => ({}))) as { error?: string }
    throw new ApiError(res.status, body.error ?? `${res.status} ${res.statusText}`)
  }
  if (res.status === 204) return undefined as T
  return (await res.json()) as T
}

export const terminalUrl = (sessionId: string): string => {
  const token = getToken()
  const origin = base || location.origin
  const q = token ? `?token=${encodeURIComponent(token)}` : ''
  return `${origin.replace(/^http/, 'ws')}/v1/sessions/${sessionId}/terminal${q}`
}

export const streamUrl = (): string => {
  const token = getToken()
  return token ? `${base}/v1/stream?token=${encodeURIComponent(token)}` : `${base}/v1/stream`
}

export const api = {
  updateProject: (id: string, patch: { name?: string; root_path?: string }) =>
    call<Project>(`/v1/projects/${id}`, { method: 'PATCH', body: patch }),
  deleteProject: (id: string) => call<void>(`/v1/projects/${id}`, { method: 'DELETE' }),
  openProject: (root_path: string) => call<Project>('/v1/projects/open', { body: { root_path } }),
  state: () => call<{ projects: Project[]; sessions: Session[] }>('/v1/state'),
  adapters: () => call<{ adapters: AdapterInfo[] }>('/v1/adapters').then((r) => r.adapters),
  approvals: (status?: string) =>
    call<{ approvals: Approval[] }>(`/v1/approvals${status ? `?status=${status}` : ''}`).then((r) => r.approvals),
  resolveApproval: (id: string, approve: boolean, remember = false) =>
    call<Approval>(`/v1/approvals/${id}/resolve`, { body: { approve, remember } }),
  mcp: () => call<McpOverview>('/v1/mcp'),
  addMcpServer: (name: string, url: string) => call<McpOverview>('/v1/mcp/servers', { body: { name, url } }),
  removeMcpServer: (name: string) => call<McpOverview>(`/v1/mcp/servers/${encodeURIComponent(name)}`, { method: 'DELETE' }),
  mcpLogin: (name: string, open: boolean) =>
    call<{ authorize_url: string }>(`/v1/mcp/servers/${encodeURIComponent(name)}/login`, { body: { open } }),
  mcpLogout: (name: string) => call<McpOverview>(`/v1/mcp/servers/${encodeURIComponent(name)}/logout`, { body: {} }),
  forgetMcpTool: (tool: string) => call<McpOverview>('/v1/mcp/always-allowed/remove', { body: { tool } }),
  events: (sessionId: string) => call<SessionEvent[]>(`/v1/sessions/${sessionId}/events`),
  createSession: (project_id: string, engine_id: string, autonomy_tier: AutonomyTier) =>
    call<Session>('/v1/sessions', { body: { project_id, engine_id, autonomy_tier } }),
  disk: (sessionId: string) => call<DiskUsage>(`/v1/sessions/${sessionId}/disk`),
  diff: (sessionId: string) => call<{ files: string[]; diff: string }>(`/v1/sessions/${sessionId}/diff`),
  fork: (sessionId: string, target_engine_id: string, goal: string, from_sha: string | null, dead_ends: string[] = []) =>
    call<{ session: Session; handoff: HandoffPacket }>(`/v1/sessions/${sessionId}/fork`, {
      body: { target_engine_id, goal, from_sha, dead_ends },
    }),
  apply: (sessionId: string) => call<{ files: string[]; applied: boolean }>(`/v1/sessions/${sessionId}/apply`, { body: {} }),
  discard: (sessionId: string) => call<void>(`/v1/sessions/${sessionId}/discard`, { body: {} }),
  sendTurn: (sessionId: string, prompt: string) => call<unknown>(`/v1/sessions/${sessionId}/turn`, { body: { prompt } }),
  rewind: (sessionId: string, target_sha: string) => call<unknown>(`/v1/sessions/${sessionId}/rewind`, { body: { target_sha } }),
  specs: (project_id: string) => call<SpecsResponse>(`/v1/specs?project_id=${project_id}`),
  scanSpecs: (project_id: string) => call<SpecsResponse>('/v1/specs/scan', { body: { project_id } }),
  runWave: (specId: string, project_id: string, engine_id: string, autonomy_tier: AutonomyTier, all: boolean) =>
    call<RunWaveResponse>(`/v1/specs/${encodeURIComponent(specId)}/run-wave`, {
      body: { project_id, engine_id, autonomy_tier, all },
    }),
}
