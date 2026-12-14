import { useCallback, useEffect, useState } from 'react'
import { type AuditReport, type SearchHit, ApiError, api } from '../api'
import { useStore } from '../store'
import { Badge, Button, Empty, Field, selectClass } from '../ui'

/** Every number of an audit report, in reading order. */
export const REPORT_ROWS: { key: keyof AuditReport; label: string }[] = [
  { key: 'files_scanned', label: 'Files scanned' },
  { key: 'files_skipped', label: 'Files skipped' },
  { key: 'chunks_total', label: 'Chunks found' },
  { key: 'kept', label: 'Kept' },
  { key: 'duplicates_removed', label: 'Duplicates removed' },
  { key: 'too_short_removed', label: 'Too short' },
  { key: 'data_file_removed', label: 'Data files' },
  { key: 'secret_removed', label: 'Secrets removed' },
  { key: 'ai_authored_excluded', label: 'AI-written, excluded' },
  { key: 'human_total', label: 'Written by people' },
  { key: 'ai_authored_total', label: 'Written by AI' },
]

/** The audit report of the latest index run. */
export function KnowledgeReport({ report }: { report: AuditReport }) {
  const tone = report.state === 'done' ? 'good' : report.state === 'failed' ? 'bad' : 'info'
  return (
    <section aria-label="Audit report" className="rounded-xl border border-line bg-surface p-4">
      <div className="mb-3 flex flex-wrap items-center gap-2 text-[13px]">
        <Badge tone={tone}>{report.state}</Badge>
        <span className="text-ink-3">
          {report.git_available ? `at ${report.head_commit?.slice(0, 7) ?? 'HEAD'}` : 'no git history'}
          {report.params.include_ai ? ' · AI-written code included' : ' · AI-written code excluded'}
        </span>
      </div>
      {report.error && <p className="mb-3 text-[13px] text-bad">{report.error}</p>}
      <dl className="grid grid-cols-2 gap-x-6 gap-y-1.5 text-[13px] sm:grid-cols-3">
        {REPORT_ROWS.map((r) => (
          <div key={r.key} className="flex justify-between gap-2" data-field={r.key}>
            <dt className="text-ink-3">{r.label}</dt>
            <dd className="num font-medium text-ink">{String(report[r.key])}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-3 text-[12px] text-ink-3">
        Provenance evidence: ledger {report.basis.ledger} · git {report.basis.git} · mixed {report.basis.mixed} · none{' '}
        {report.basis.none}
      </p>
    </section>
  )
}

export function SearchResults({ hits }: { hits: SearchHit[] }) {
  if (hits.length === 0) return <p className="text-[13px] text-ink-3">No matches.</p>
  return (
    <ul className="space-y-2">
      {hits.map((h) => (
        <li key={`${h.path}:${h.start_line}`} className="rounded-lg border border-line bg-surface p-3">
          <p className="mono text-[12px] text-ink-2">
            {h.path}:{h.start_line}-{h.end_line} {h.provenance === 'ai' && <Badge tone="warn">AI-written</Badge>}
          </p>
          <pre className="mono mt-1.5 whitespace-pre-wrap text-[12px] text-ink">{h.snippet}</pre>
        </li>
      ))}
    </ul>
  )
}

export function Knowledge() {
  const { projects, projectId, setProject, setError, scope } = useStore()
  const [report, setReport] = useState<AuditReport | null>(null)
  const [missing, setMissing] = useState(false)
  const [q, setQ] = useState('')
  const [hits, setHits] = useState<SearchHit[] | null>(null)
  const load = useCallback(async () => {
    if (!projectId) return
    try {
      setReport(await api.knowledgeAudit(projectId))
      setMissing(false)
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) {
        setReport(null)
        setMissing(true)
      } else setError((e as Error).message)
    }
  }, [projectId, setError])
  useEffect(() => void load(), [load])
  const index = async () => {
    if (!projectId) return
    try {
      await api.knowledgeIndex(projectId)
      setTimeout(() => void load(), 1000)
    } catch (e) {
      setError((e as Error).message)
    }
  }
  const search = async () => {
    if (!projectId || !q.trim()) return
    try {
      setHits(await api.knowledgeSearch(projectId, q.trim()))
    } catch (e) {
      setError((e as Error).message)
    }
  }
  return (
    <div className="mx-auto max-w-3xl space-y-5 px-4 py-6 sm:px-8">
      <header>
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Knowledge</h1>
        <p className="mt-0.5 text-[13.5px] text-ink-3">What the project index keeps, what it drops, and why.</p>
      </header>
      {projects.length > 1 && (
        <Field label="Project">
          <select className={selectClass} value={projectId ?? ''} onChange={(e) => setProject(e.target.value)}>
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </Field>
      )}
      {!projectId && <Empty icon="folder">Add a project first.</Empty>}
      {report && <KnowledgeReport report={report} />}
      {missing && <p className="text-[13px] text-ink-3">This project has not been indexed yet.</p>}
      {projectId && (
        <Button
          icon="refresh"
          disabled={scope === 'viewer'}
          title={scope === 'viewer' ? 'needs an admin token' : undefined}
          onClick={() => void index()}
        >
          Index now
        </Button>
      )}
      {projectId && (
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            void search()
          }}
        >
          <input
            aria-label="Search knowledge"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Search the index"
            className={selectClass}
          />
          <Button type="submit" icon="search" disabled={!q.trim()}>
            Search
          </Button>
        </form>
      )}
      {hits && <SearchResults hits={hits} />}
    </div>
  )
}
