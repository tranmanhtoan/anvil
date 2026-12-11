// A scripted OpenAI-compatible model server for the `local` engine: the first reply of every
// conversation writes a file (which needs approval at the `low` tier), the second finishes.
import { createServer } from 'node:http'

const port = Number(process.env.FAKE_MODEL_PORT ?? 7791)

const sse = (events) => events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('') + 'data: [DONE]\n\n'
const call = (id, name, args) => ({
  choices: [{ delta: { tool_calls: [{ index: 0, id, function: { name, arguments: JSON.stringify(args) } }] } }],
})

createServer((req, res) => {
  if (req.method === 'GET' && req.url?.endsWith('/models')) {
    res.setHeader('content-type', 'application/json')
    return res.end(JSON.stringify({ data: [{ id: 'fake-model' }] }))
  }
  let body = ''
  req.on('data', (c) => (body += c))
  req.on('end', () => {
    const messages = JSON.parse(body || '{}').messages ?? []
    const sawToolResult = messages.some((m) => m.role === 'tool')
    const reply = sawToolResult
      ? call('c2', 'finish_task', { summary: 'wrote e2e.txt' })
      : call('c1', 'write_file', { path: 'e2e.txt', content: 'from the fake model\n' })
    res.setHeader('content-type', 'text/event-stream')
    res.end(sse([reply, { choices: [], usage: { prompt_tokens: 1, completion_tokens: 1 } }]))
  })
}).listen(port, '127.0.0.1')
