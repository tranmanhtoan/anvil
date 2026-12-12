import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import './index.css'
import { bootstrapTauri } from './tauri'

// In the desktop shell, learn the daemon URL and token before the first request.
await bootstrapTauri().catch((e: unknown) => console.error('daemon bootstrap failed', e))

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
