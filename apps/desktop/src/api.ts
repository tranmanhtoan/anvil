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

export type TokenScope = 'admin' | 'viewer'
export interface TokenInfo { id: string; label: string; scope: TokenScope; created_at: number; last_used_at?: number; revoked_at?: number }
export interface FleetInstance { id: string; name: string; base_url: string; allow_plain_http: boolean; created_at: number }
export interface NewFleetInstance { name: string; base_url: string; token: string; ca_pem?: string; allow_plain_http?: boolean }
export interface ResourcesResponse {
  version: string
  uptime_s: number
  cpu_percent?: number
  mem_total_mb?: number
  mem_available_mb?: number
  running_sessions: number
  pending_approvals: number
  device_tier: string
}
export interface FleetStatus {
  reachable: boolean
  latency_ms: number
  version?: string
  resources?: ResourcesResponse
  sessions?: { id: string; engine_id: string; status: SessionStatus }[]
  pending_approvals?: number
  error?: string
}
export interface LogLine { ts: number; level: string; target: string; message: string }
export interface AuditReport {
  run_id: string
  state: 'running' | 'done' | 'failed'
  error: string | null
  started_at: number
  finished_at: number | null
  head_commit: string | null
  git_available: boolean
  files_scanned: number
  files_skipped: number
  chunks_total: number
  kept: number
  duplicates_removed: number
  too_short_removed: number
  data_file_removed: number
  secret_removed: number
  ai_authored_excluded: number
  ai_authored_total: number
  human_total: number
  basis: { ledger: number; git: number; mixed: number; none: number }
  params: { include_ai: boolean; min_chunk_chars: number; max_chunk_chars: number }
}
export interface SearchHit { path: string; start_line: number; end_line: number; provenance: 'human' | 'ai'; score: number; snippet: string }
export type HealthStatus = 'healthy' | 'degraded' | 'down' | 'probation'
export interface EngineView {
  engine_id: string
  display_name: string
  vendor: string
  installed: boolean
  role: 'lead' | 'deputy' | 'multimodal' | 'member' | null
  enabled: boolean
  priority: number
  health: { status: HealthStatus; consecutive_failures: number; cooldown_until: number | null; last_error_class: string | null }
  stats7d: { done: number; failed: number; mean_latency_ms: number; p95_latency_ms: number; cost_usd: number }
}
export interface FailoverRecord { id: number; from_session_id: string; to_session_id: string; from_engine: string; to_engine: string; reason: string; created_at: number }
export interface RankedEngine { engine_id: string; score: number; reasons: string[] }
export interface RouteSuggestion { task_type: string; ranked: RankedEngine[] }
export interface DeviceView {
  snapshot: {
    ram_total_mb: number | null
    ram_available_mb: number | null
    gpu: { name: string; vram_total_mb: number; vram_free_mb?: number; unified: boolean } | null
    battery: { percent: number; charging: boolean } | null
    thermal: 'nominal' | 'fair' | 'serious' | 'critical' | null
  }
  tier: 'lite' | 'standard' | 'pro' | 'max'
  recommended: { tier: string; model: string; approx_gb: number; notes: string }[]
  chain: { model: string; min_battery_pct?: number; max_thermal?: string; min_free_mem_mb?: number }[] | null
  probe_ok: boolean
}

const TOKEN_KEY = 'anvil.token'

/** Daemon origin. Empty in the browser (same origin, via the dev proxy); absolute in the Tauri shell. */
let base = ''
export const setBase = (url: string) => { base = url.replace(/\/$/, '') }

/** Set when the user ticked "remember on this device"; the token then lives in localStorage. */
const REMEMBER_KEY = 'anvil.token.remember'

/** Needed only when the UI is not served through the dev proxy (which injects the token).
 *  Held in sessionStorage unless the user asked to be remembered. */
export const getToken = (): string | null => sessionStorage.getItem(TOKEN_KEY) ?? localStorage.getItem(TOKEN_KEY)
export const setToken = (t: string, remember = false) => {
  const token = t.trim()
  if (remember) {
    localStorage.setItem(TOKEN_KEY, token)
    localStorage.setItem(REMEMBER_KEY, '1')
    sessionStorage.removeItem(TOKEN_KEY)
  } else {
    sessionStorage.setItem(TOKEN_KEY, token)
    localStorage.removeItem(TOKEN_KEY)
    localStorage.removeItem(REMEMBER_KEY)
  }
}
export const clearToken = () => {
  sessionStorage.removeItem(TOKEN_KEY)
  localStorage.removeItem(TOKEN_KEY)
  localStorage.removeItem(REMEMBER_KEY)
}

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
  }
}

const authHeaders = (): Record<string, string> => {
  const token = getToken()
  return token ? { authorization: `Bearer ${token}` } : {}
}

async function call<T>(path: string, init?: { method?: string; body?: unknown }): Promise<T> {
  const headers: Record<string, string> = authHeaders()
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

/** Path on this daemon for `path` of fleet instance `instanceId`; the local path when absent. */
export const fleetPath = (path: string, instanceId?: string): string =>
  instanceId ? `/v1/fleet/${encodeURIComponent(instanceId)}/proxy${path}` : path

/** One parsed Server-Sent Event: the joined `data:` lines. */
export interface SseMessage { event: string; data: string }

/** Splits a text stream into SSE messages; carries partial lines and events across chunks. */
export function sseParser(onMessage: (m: SseMessage) => void): (chunk: string) => void {
  let buf = ''
  let data: string[] = []
  let event = 'message'
  return (chunk) => {
    buf += chunk
    let nl: number
    while ((nl = buf.search(/\r?\n/)) >= 0) {
      const line = buf.slice(0, nl)
      buf = buf.slice(nl + (buf[nl] === '\r' ? 2 : 1))
      if (line === '') {
        if (data.length) onMessage({ event, data: data.join('\n') })
        data = []
        event = 'message'
      } else if (line.startsWith('data:')) {
        data.push(line.slice(5).replace(/^ /, ''))
      } else if (line.startsWith('event:')) {
        event = line.slice(6).trim()
      }
    }
  }
}

/** Reads an SSE stream with `fetch` so an `Authorization` header can be sent (EventSource
 *  cannot), which keeps tokens out of URLs. Resolves when the stream ends or is aborted. */
export async function readSse(url: string, onEvent: (m: SseMessage) => void, signal?: AbortSignal): Promise<void> {
  const res = await fetch(base + url, { headers: { ...authHeaders(), accept: 'text/event-stream' }, signal })
  if (!res.ok || !res.body) throw new ApiError(res.status, `${res.status} ${res.statusText}`)
  const reader = res.body.getReader()
  const decoder = new TextDecoder()
  const feed = sseParser(onEvent)
  const stop = () => void reader.cancel().catch(() => {})
  signal?.addEventListener('abort', stop)
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      feed(decoder.decode(value, { stream: true }))
    }
  } catch (e) {
    if (signal?.aborted) return
    throw e
  } finally {
    signal?.removeEventListener('abort', stop)
    reader.releaseLock()
  }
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
  whoami: () => call<{ scope: TokenScope }>('/v1/auth/whoami'),
  tokens: () => call<{ tokens: TokenInfo[] }>('/v1/auth/tokens').then((r) => r.tokens),
  createToken: (label: string, scope: TokenScope) => call<{ id: string; token: string; scope: TokenScope }>('/v1/auth/tokens', { body: { label, scope } }),
  revokeToken: (id: string) => call<void>(`/v1/auth/tokens/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  resources: () => call<ResourcesResponse>('/v1/resources'),
  knowledgeAudit: (projectId: string) => call<AuditReport>(`/v1/projects/${projectId}/knowledge/audit`),
  knowledgeIndex: (projectId: string, include_ai = false) =>
    call<{ run_id: string }>(`/v1/projects/${projectId}/knowledge/index`, { body: { include_ai } }),
  knowledgeSearch: (projectId: string, q: string) =>
    call<SearchHit[]>(`/v1/projects/${projectId}/knowledge/search?q=${encodeURIComponent(q)}`),
  teamEngines: () => call<EngineView[]>('/v1/team/engines'),
  teamFailovers: () => call<FailoverRecord[]>('/v1/team/failovers?limit=20'),
  routeSuggest: (prompt: string, has_image = false) => call<RouteSuggestion>('/v1/route/suggest', { body: { prompt, has_image } }),
  device: () => call<DeviceView>('/v1/device'),
  fleetInstances: () => call<{ instances: FleetInstance[] }>('/v1/fleet/instances').then((r) => r.instances),
  fleetAdd: (req: NewFleetInstance) => call<{ id: string; name: string; base_url: string }>('/v1/fleet/instances', { body: req }),
  fleetRemove: (id: string) => call<void>(`/v1/fleet/instances/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  fleetStatus: (id: string) => call<FleetStatus>(`/v1/fleet/instances/${encodeURIComponent(id)}/status`),
  /** Read and act on a session or approval of this daemon, or of fleet instance `instanceId`. */
  fleetSessions: (instanceId?: string) => call<Session[]>(fleetPath('/v1/sessions', instanceId)),
  /** Pending approvals. The proxy forwards no `status` filter, so filtering happens here. */
  fleetApprovals: (instanceId?: string) =>
    call<{ approvals: Approval[] }>(fleetPath('/v1/approvals', instanceId)).then((r) =>
      r.approvals.filter((a) => a.status === 'pending'),
    ),
  fleetResolve: (approvalId: string, approve: boolean, instanceId?: string) =>
    call<Approval>(fleetPath(`/v1/approvals/${approvalId}/resolve`, instanceId), { body: { approve } }),
  fleetEvents: (sessionId: string, instanceId?: string) =>
    call<SessionEvent[]>(fleetPath(`/v1/sessions/${sessionId}/events`, instanceId)),
  fleetDiff: (sessionId: string, instanceId?: string) =>
    call<{ files: string[]; diff: string }>(fleetPath(`/v1/sessions/${sessionId}/diff`, instanceId)),
  fleetRewind: (sessionId: string, target_sha: string, instanceId?: string) =>
    call<unknown>(fleetPath(`/v1/sessions/${sessionId}/rewind`, instanceId), { body: { target_sha } }),
  fleetLogsUrl: (instanceId?: string) => fleetPath('/v1/logs/stream?level=info', instanceId),
}
