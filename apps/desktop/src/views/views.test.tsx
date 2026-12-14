import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import type { AuditReport, EngineView } from '../api'
import { KnowledgeReport, REPORT_ROWS } from './Knowledge'
import { RouteRanking, TeamTable } from './Team'

const report: AuditReport = {
  run_id: 'r1',
  state: 'done',
  error: null,
  started_at: 1,
  finished_at: 2,
  head_commit: 'abcdef1234',
  git_available: true,
  files_scanned: 11,
  files_skipped: 12,
  chunks_total: 100,
  kept: 61,
  duplicates_removed: 13,
  too_short_removed: 14,
  data_file_removed: 5,
  secret_removed: 3,
  ai_authored_excluded: 4,
  ai_authored_total: 21,
  human_total: 76,
  basis: { ledger: 7, git: 8, mixed: 9, none: 10 },
  params: { include_ai: false, min_chunk_chars: 80, max_chunk_chars: 1500 },
}

describe('KnowledgeReport', () => {
  it('renders every report field from the fixture', () => {
    const html = renderToStaticMarkup(<KnowledgeReport report={report} />)
    for (const r of REPORT_ROWS) {
      expect(html).toContain(`data-field="${r.key}"`)
      expect(html).toContain(`>${String(report[r.key])}</dd>`)
    }
    expect(html).toContain('Secrets removed')
    expect(html).toContain('AI-written, excluded')
    expect(html).toContain('ledger 7')
    expect(html).toContain('none 10')
    expect(html).toContain('abcdef1')
    expect(html).toContain('AI-written code excluded')
  })
})

const engine = (id: string, status: EngineView['health']['status']): EngineView => ({
  engine_id: id,
  display_name: id,
  vendor: 'v',
  installed: true,
  role: 'deputy',
  enabled: true,
  priority: 100,
  health: { status, consecutive_failures: 0, cooldown_until: null, last_error_class: null },
  stats7d: { done: 9, failed: 1, mean_latency_ms: 1, p95_latency_ms: 2, cost_usd: 0 },
})

describe('TeamTable', () => {
  it('renders a health badge for every status including probation', () => {
    const html = renderToStaticMarkup(
      <TeamTable engines={['healthy', 'degraded', 'down', 'probation'].map((s, i) => engine(`e${i}`, s as never))} />,
    )
    for (const s of ['healthy', 'degraded', 'down', 'probation']) expect(html).toContain(`>${s}</span>`)
    expect(html).toContain('9 / 1')
  })
})

describe('RouteRanking', () => {
  it('renders every engine with its reasons', () => {
    const html = renderToStaticMarkup(
      <RouteRanking result={{ task_type: 'test', ranked: [{ engine_id: 'b', score: 0.812, reasons: ['success 0.83 (9/10 test tasks)', 'health probation x0.5'] }] }} />,
    )
    expect(html).toContain('1. b')
    expect(html).toContain('0.81')
    expect(html).toContain('success 0.83 (9/10 test tasks)')
    expect(html).toContain('health probation x0.5')
  })
  it('says so when nothing is eligible', () => {
    expect(renderToStaticMarkup(<RouteRanking result={{ task_type: 'other', ranked: [] }} />)).toContain('No eligible engine')
  })
})
