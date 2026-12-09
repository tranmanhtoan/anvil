# Anvil Universal Adapter Specification (`*.adapter.toml`, v1)

Anvil loads every `*.adapter.toml` file in `adapters/` (and future user plugin directories) at daemon startup. External coding agents run **out-of-process** over structured JSON-RPC / NDJSON streams — never via fragile PTY scraping.

## Transport Hierarchy (`transport`)
1. `native_rpc` — First-class stateful JSON-RPC daemons (e.g., `codex app-server`).
2. `acp_stdio` — Agent Client Protocol (JSON-RPC 2.0 over stdio, e.g., `kiro-cli acp --agent-engine=v3`, `agy acp`, `gemini --acp`).
3. `ndjson_stdio` — Structured streaming CLI subprocesses (e.g., `claude -p --output-format stream-json --input-format stream-json`).
4. `builtin_local` — Anvil's built-in Rust Local LLM Harness (Ollama v0.14+, LM Studio v0.4.1+, vLLM, SGLang, oMLX).
5. `mock` — Deterministic zero-cost replay engine for CI and E2E testing.

## Authentication & Vendor ToS Policy
Anvil strictly forbids scraping or proxying consumer-plan OAuth tokens. Adapters MUST authenticate via:
- Native untouched CLI login (`native_cli_or_env`)
- Metered BYOK API keys stored in the OS keychain (`env_keys`)
- Local inference runtimes (`local_or_optional_key`)
