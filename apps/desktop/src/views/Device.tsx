import { useEffect, useState } from 'react'
import { type DeviceView, api } from '../api'
import { useStore } from '../store'
import { Badge } from '../ui'

const gib = (mb: number | null | undefined) => (mb == null ? 'unknown' : `${(mb / 1024).toFixed(1)} GiB`)

export function DeviceCard({ device }: { device: DeviceView }) {
  const s = device.snapshot
  return (
    <section aria-label="This machine" className="space-y-3 rounded-xl border border-line bg-surface p-4 text-[13px]">
      <p className="flex items-center gap-2">
        Model tier <Badge tone="info">{device.tier}</Badge>
        {!device.probe_ok && <span className="text-ink-3">(could not read this machine)</span>}
      </p>
      <dl className="grid grid-cols-2 gap-x-6 gap-y-1">
        <dt className="text-ink-3">Memory</dt>
        <dd>
          {gib(s.ram_available_mb)} free of {gib(s.ram_total_mb)}
        </dd>
        <dt className="text-ink-3">GPU</dt>
        <dd>{s.gpu ? `${s.gpu.name} (${gib(s.gpu.vram_total_mb)})` : 'none found'}</dd>
        <dt className="text-ink-3">Battery</dt>
        <dd>{s.battery ? `${s.battery.percent}%${s.battery.charging ? ', charging' : ''}` : 'none'}</dd>
        <dt className="text-ink-3">Thermal</dt>
        <dd>{s.thermal ?? 'unknown'}</dd>
      </dl>
      <div>
        <h2 className="mb-1 text-[11px] font-semibold uppercase tracking-wider text-ink-3">Fallback chain</h2>
        {device.chain?.length ? (
          <ol className="list-decimal pl-5">
            {device.chain.map((c) => (
              <li key={c.model} className="mono text-[12px]">
                {c.model}
              </li>
            ))}
          </ol>
        ) : (
          <p className="text-ink-3">Not set; the local engine uses its configured model.</p>
        )}
      </div>
    </section>
  )
}

export function Device() {
  const setError = useStore((s) => s.setError)
  const [device, setDevice] = useState<DeviceView | null>(null)
  useEffect(() => {
    api.device().then(setDevice).catch((e: Error) => setError(e.message))
  }, [setError])
  return (
    <div className="mx-auto max-w-3xl space-y-5 px-4 py-6 sm:px-8">
      <header>
        <h1 className="text-[22px] font-bold leading-tight tracking-tight">Device</h1>
        <p className="mt-0.5 text-[13.5px] text-ink-3">What this machine can run, and which local model a turn uses.</p>
      </header>
      {device && <DeviceCard device={device} />}
    </div>
  )
}
