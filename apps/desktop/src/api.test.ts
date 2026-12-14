import { beforeEach, describe, expect, it } from 'vitest'
import { api, clearToken, fleetPath, getToken, readSse, setToken, sseParser, type SseMessage } from './api'
import { MemoryStorage, json, mockFetch } from './testing'
import { resolveFleetApproval } from './views/Fleet'

beforeEach(() => {
  globalThis.localStorage = new MemoryStorage()
  globalThis.sessionStorage = new MemoryStorage()
})

describe('fleetPath', () => {
  it('adds the proxy prefix only for an instance id', () => {
    expect(fleetPath('/v1/sessions')).toBe('/v1/sessions')
    expect(fleetPath('/v1/sessions', 'abc')).toBe('/v1/fleet/abc/proxy/v1/sessions')
    expect(fleetPath('/v1/x', 'a/b')).toBe('/v1/fleet/a%2Fb/proxy/v1/x')
  })
  it('fleet calls go through the proxy, local calls do not', async () => {
    const calls = mockFetch(() => json([]))
    await api.fleetSessions('i1')
    await api.fleetSessions()
    expect(calls.map((c) => c.url)).toEqual(['/v1/fleet/i1/proxy/v1/sessions', '/v1/sessions'])
  })
})

describe('sseParser', () => {
  const collect = () => {
    const out: SseMessage[] = []
    return { out, feed: sseParser((m) => out.push(m)) }
  }
  it('joins split chunks and multi-line data', () => {
    const { out, feed } = collect()
    feed('data: {"a"')
    feed(':1}\n\nda')
    feed('ta: line1\ndata: line2\n\n')
    expect(out).toEqual([
      { event: 'message', data: '{"a":1}' },
      { event: 'message', data: 'line1\nline2' },
    ])
  })
  it('handles CRLF, event names, comments and empty events', () => {
    const { out, feed } = collect()
    feed(': heartbeat\r\n\r\nevent: log\r\ndata: x\r\n\r\n\n\n')
    expect(out).toEqual([{ event: 'log', data: 'x' }])
  })
})

const streamOf = (chunks: string[], hold = false) =>
  new ReadableStream<Uint8Array>({
    start(c) {
      for (const ch of chunks) c.enqueue(new TextEncoder().encode(ch))
      if (!hold) c.close()
    },
  })

describe('readSse', () => {
  it('sends the Authorization header and reads every event', async () => {
    setToken('tok-1')
    const calls = mockFetch(() => new Response(streamOf(['data: 1\n\nda', 'ta: 2\n\n'])))
    const got: string[] = []
    await readSse('/v1/fleet/i/proxy/v1/stream', (m) => got.push(m.data))
    expect(got).toEqual(['1', '2'])
    expect(calls[0]?.headers.authorization).toBe('Bearer tok-1')
    expect(calls[0]?.url).not.toContain('token=')
  })
  it('resolves quietly when aborted', async () => {
    mockFetch(() => new Response(streamOf(['data: a\n\n'], true)))
    const ctl = new AbortController()
    const got: string[] = []
    const done = readSse('/x', (m) => {
      got.push(m.data)
      ctl.abort()
    }, ctl.signal)
    await expect(done).resolves.toBeUndefined()
    expect(got).toEqual(['a'])
  })
  it('rejects on an HTTP error', async () => {
    mockFetch(() => new Response('no', { status: 502 }))
    await expect(readSse('/x', () => {})).rejects.toThrow('502')
  })
})

describe('token storage', () => {
  it('uses sessionStorage by default', () => {
    setToken(' abc ')
    expect(sessionStorage.getItem('anvil.token')).toBe('abc')
    expect(localStorage.getItem('anvil.token')).toBeNull()
    expect(getToken()).toBe('abc')
  })
  it('uses localStorage only when asked to remember', () => {
    setToken('abc', true)
    expect(localStorage.getItem('anvil.token')).toBe('abc')
    expect(localStorage.getItem('anvil.token.remember')).toBe('1')
    expect(sessionStorage.getItem('anvil.token')).toBeNull()
    setToken('def')
    expect(localStorage.getItem('anvil.token')).toBeNull()
    expect(getToken()).toBe('def')
    clearToken()
    expect(getToken()).toBeNull()
  })
})

describe('fleet approvals', () => {
  it('resolve the right approval with the right decision through the proxy', async () => {
    const calls = mockFetch(() => json({ id: 'a1' }))
    await resolveFleetApproval('inst', 'a1', true)
    await resolveFleetApproval('inst', 'a2', false)
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ['POST', '/v1/fleet/inst/proxy/v1/approvals/a1/resolve', { approve: true }],
      ['POST', '/v1/fleet/inst/proxy/v1/approvals/a2/resolve', { approve: false }],
    ])
  })
})

describe('fleet approvals list', () => {
  it('keeps only pending approvals', async () => {
    mockFetch(() => json({ approvals: [{ id: 'a', status: 'pending' }, { id: 'b', status: 'approved' }] }))
    expect((await api.fleetApprovals('i')).map((a) => a.id)).toEqual(['a'])
  })
})
