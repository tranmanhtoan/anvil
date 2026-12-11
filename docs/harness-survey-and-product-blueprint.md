# Anvil — Khảo sát Hệ sinh thái Agent Harness (2025–2026) & Bản thiết kế Sản phẩm – Kiến trúc

> **Trạng thái:** Bản thiết kế Chiến lược & Kỹ thuật (v1.1 — đã đối chiếu với repo chính `D:\VIBERCODE\anvil` tại mốc **M2.3 hoàn tất**)  
> **Phạm vi:** Tổng hợp khảo sát 31 công cụ (17 Desktop/IDE Orchestrator + 14 CLI/Headless Harness), đối chiếu trực tiếp với `AGENTS.md`, `docs/PLAN.md`, `docs/PROGRESS.md` và 8 crates hiện có trong `D:\VIBERCODE\anvil`, xác định phần **net-new** cần bổ sung vào roadmap.  
> **Bốn trụ cột thiết kế bất biến (Non-Negotiable Pillars):**
> 1. **Nhanh – Gọn – Nhẹ:** Pure Rust daemon (`anvild`), nhị phân nhỏ gọn, RAM nhàn rỗi `<25 MB`, khởi động `<50 ms`, không nhúng Electron/Node/Python, mọi module nặng đều đi sau Cargo feature flags.
> 2. **Zero-Config & Tự động Tích hợp (Auto-Discovery):** Quét âm thầm 2 pha (Pha 1 `<200 ms` không subprocess mở UI tức thì; Pha 2 xác thực nền qua SSE) ngay lần chạy đầu để tái sử dụng toàn bộ CLI, gói đăng ký sẵn có (BYOS), Local LLM, MCP server, `SKILL.md`, và file rules có sẵn trên máy — không dựng tường API key.
> 3. **Dễ dùng cho người mới & user cơ bản:** Từ lúc mở app/CLI đến khi chạy xong tác vụ đầu tiên **dưới 30 giây**; ngôn ngữ tự nhiên (plain-English), cơ chế an toàn mặc định + hoàn tác 1 chạm, ẩn hoàn toàn khái niệm Git worktree/TOML/SHA ở màn hình mặc định.
> 4. **Phân cấp tính năng theo 4 trình độ (Progressive Disclosure):** Level 1 (Cơ bản / Người mới) → Level 2 (Daily Dev) → Level 3 (Power Orchestrator) → Level 4 (Hacker / Enterprise), mở khóa đúng lúc theo ngữ cảnh sử dụng (*just-in-time*) kết hợp nút chuyển chế độ chủ động.

---

## 1. Tóm tắt Điều hành & Định vị Chiến lược của Anvil

### 1.1 Khoảng trống thị trường 2025–2026
Thị trường multi-agent coding năm 2025–2026 bị phân cực thành ba nhóm, và cả ba đều có điểm nghẽn lớn:
1. **Nhóm IDE fork nặng nền Electron/JVM** (*Cursor, Windsurf, AWS Kiro, Google Antigravity, JetBrains Air, VS Code Agent HQ*): Tiêu tốn `600 MB – 2+ GB` RAM ngay khi rảnh, khởi động `2–4 giây`, và khóa chặt người dùng vào một hệ sinh thái/hãng bán mô hình duy nhất.
2. **Nhóm Orchestrator Desktop chuyên dụng** (*Conductor, Emdash, Orca, Crystal/Nimbalyst, Codex Desktop, Claude Desktop*): Phần lớn vẫn chạy Electron (hoặc nhúng nhiều tab Chromium tốn hàng GB RAM như Orca), ưu tiên macOS (Conductor, Superset/Paradev), hoặc chỉ hỗ trợ một nhà cung cấp.
3. **Nhóm Terminal/Editor siêu nhẹ viết bằng Rust/Go** (*Zed, Warp, Goose, Crush, Codex CLI*): Tốc độ tức thì (`<200 MB` RAM), nhưng lại thiếu lớp điều phối đa-engine đồng nhất (*multi-engine fleet orchestration*), thiếu bộ định tuyến hạn mức đa tài khoản (*multi-profile quota routing*), và thiếu cơ chế hoàn tác ngoài cây Git (*Shadow-Git Time-Machine*).

### 1.2 Lợi thế cấu trúc của Anvil
Anvil đứng đúng vào khoảng trống chưa ai chiếm lĩnh: **một Control Plane đa-engine viết thuần bằng Rust (`anvild`), hoàn toàn Zero-Telemetry (MIT), tách rời khỏi lớp giao diện mỏng (CLI / TUI / Embedded Web / Tauri v2), chạy đồng nhất trên Windows, macOS và Linux.**

```mermaid
flowchart LR
    UI["Thin Shells: CLI / TUI / Web / Tauri v2"] -->|"HTTP + AG-UI SSE / MCP"| Daemon["anvild (Pure Rust Core Daemon)"]
    Daemon --> Store["anvil-store (SQLite WAL Out-of-Tree)"]
    Daemon --> WT["anvil-worktree (Pre-warmed Pool + Shadow-Git)"]
    Daemon --> Bridge["anvil-adapters (Native RPC / ACP / NDJSON / HTTP SSE)"]
    Bridge --> Engines["BYO Engines: Claude, Codex, Kiro, Gemini, OpenCode, Rovo, Local LLM"]
```

Ba lợi thế kiến trúc cốt lõi giúp Anvil vượt trội:
- **Zero Git Pollution tuyệt đối:** Toàn bộ nhật ký sự kiện (SQLite WAL), kho snapshot thời gian thực (`ShadowGit` dạng bare repo ngoài thư mục dự án), chỉ mục mã nguồn (Repo Map), và hồ sơ tài khoản cô lập đều nằm trong thư mục dữ liệu của hệ điều hành — không bao giờ làm bẩn `.git/` hay working tree của người dùng.
- **Worktree + Shadow-Git Time-Machine hai chiều:** Mọi tác vụ chạy trong bản sao cô lập và tự động chụp snapshot trước/sau mỗi lượt (`turn`). Người mới có thể bấm **Hoàn tác (Rewind)** bất kỳ bước nào mà không cần biết `git reflog` hay `git reset`.
- **Trung lập tuyệt đối (BYOS + BYOK + Local-First):** Không thu phí trung gian, tận dụng ngay gói đăng ký có sẵn (*Claude Code, Codex, Gemini CLI, Kiro, Rovo, Antigravity*) lẫn mô hình cục bộ (*Ollama, LM Studio, vLLM, llama.cpp*), và cho phép chuyển giao giữa chừng giữa các engine qua `HandoffPacket`.

### 1.3 Hiện trạng thực tế của repo `D:\VIBERCODE\anvil` (Đối chiếu M2.3 Baseline)
Theo kiểm toán thực tế repo `D:\VIBERCODE\anvil` (`8 crates`, `7` manifest `adapters/*.adapter.toml`, Rust Edition `2024`, MSRV `1.85`, `37+` tests xanh):
- **Đã hoàn tất (M1 + M2.1 + M2.2 + M2.3):**
  - `core-protocol`, `core-store` (SQLite WAL + `projects`, `sessions`, `events`, `spec_waves`, `approvals`), `core-worktree` (`ShadowGit` + `WorktreeManager`), `daemon` (`anvild` + `/v1/*` + `/v1/stream` + `/v1/approvals` + `/v1/adapters/health`), `cli` (`anvil`).
  - `core-broker` (M2.1): Graded Autonomy Matrix, Universal Hook Bus (`.kiro/hooks/*.json` + `.anvil/hooks.toml`, exit-2 hard block, re-entrancy cap 3), Approval Inbox, Turn Rate-Limiter (60/phút), `SecretStore`.
  - `core-sandbox` (M2.2): `SandboxPolicy` (`check_read`/`check_write`), Seatbelt (macOS), `bwrap` (Linux), Win32 Job Object + WSL2 wrapper.
  - `core-adapters` (M2.3): Live runners đã chạy cho `AcpAdapter` (`acp.rs` — `kiro`, `antigravity`), `CodexAdapter` (`codex.rs` — `codex app-server`), `NdjsonAdapter` (`ndjson.rs` — `claude-code`), `health.rs` (`GET /v1/adapters/health`), `anvil-fake-agent` tests, và manifest mới `adapters/rovo.adapter.toml` (`TransportKind::HttpSse`).
  - `README.md` đã đồng bộ dùng `--bind 127.0.0.1:7700` và bổ sung hướng dẫn GNU toolchain Windows; tài liệu `AGENTS.md`, `docs/architecture.md`, `docs/PLAN.md`, `docs/PROGRESS.md`, `.kiro/specs/phase1-core/` đã được thiết lập đầy đủ.
- **Khoảng trống & Phần Net-New cần bổ sung ngay (chưa có trong `docs/PLAN.md` hiện tại):**
  1. **Lỗ hổng bảo mật Localhost cần vá gấp:** `crates/daemon/src/lib.rs:167` vẫn đang dùng `CorsLayer::permissive()` không xác thực trong khi live adapters đã hoạt động — cần siết CORS + tự sinh `daemon.token` (`0600`) ngay lập tức.
  2. **Trải nghiệm Zero-Config & Người mới (<30 giây):** Chưa có `PreflightScanner` 2 pha (dò CLI + Local LLM + MCP/Skills/Rules có sẵn), chưa có `anvil ask` / `anvil apply` / dọn worktree bằng `WorktreeManager::remove`, chưa hỗ trợ thư mục non-Git cô lập, mặc định vẫn bám CWD (`.anvil-dev`, `adapters`) thay vì OS app-data + `include_str!`.
  3. **Phân cấp 4 trình độ (`anvil tier <1|2|3|4>`):** `docs/PLAN.md` đang nhảy thẳng sang M4 Power UI mà chưa có lớp Progressive Disclosure cho người mới.
  4. **Vệ sinh hiệu năng `Cargo.toml` & bổ sung Rovo `http_sse` runner + adapter P0 (`gemini-cli`, `opencode`, `aider`, `goose`).**

---

## 2. Khảo sát Toàn cảnh Hệ sinh thái Harness (2025–2026)

### 2.1 Nhóm Desktop & IDE Multi-Agent Orchestrator (17 công cụ)

| Công cụ | Mô hình cốt lõi | Tính năng "sát thủ" (Killer Feature) | Tốc độ / Tài nguyên | UX cho người mới (+ / –) |
| :--- | :--- | :--- | :--- | :--- |
| **Conductor** | App macOS native BYOS theo worktree | Review ưu tiên diff (*diff-first*), gắn issue Linear/GH → worktree, Firecracker microVM cloud | **Nhanh** (native macOS) | **+**: Diff sạch, dùng gói sẵn có. **–**: Chỉ có macOS; đòi hỏi rành Git/PR. |
| **Crystal → Nimbalyst** | Open-source IVE (tiến hóa 2026) | So sánh đa hướng tiếp cận song song (cùng 1 prompt trên nhiều worktree) + Kanban + iOS monitor | **Trung bình** (Electron) | **+**: So sánh diff trực quan. **–**: Nặng hơn native; nhiều phiên dễ ngợp. |
| **Vibe Kanban** | Daemon Rust (Axum/Tokio) + SQLite + React | Bảng Kanban (`To Do → Review → Done`) ánh xạ 1:1 tới worktree + bình luận trực tiếp trên diff | **Backend nhanh / UI nhẹ–TB** | **+**: Tư duy Trello dễ hiểu; chạy nhanh qua `npx`. **–**: Cần tự cài CLI trước. |
| **Superset → Paradev** | Orchestrator terminal/IDE local-first | Preset `.superset/setup.sh`, routing local bằng Caddy, nhảy nhanh sang IDE | **Trung bình** (ưu tiên macOS) | **+**: Tốc độ cao cho dân terminal. **–**: Nặng cấu hình script; khó cho người mới. |
| **Emdash** | ADE đa nền tảng (Local + SSH + Cloud 2.0) | **Pre-pooled worktrees (~500 ms)**, tích hợp 6 issue tracker, tác vụ định kỳ | **Trung bình** (Electron đa nền tảng) | **+**: Tự phát hiện CLI có sẵn; chạy tốt Win/Mac/Linux. **–**: Nhiều tính năng enterprise gây rối mắt. |
| **Orca** | ADE đa nền tảng + CLI & MCP tự lái | **CLI/MCP parity** (`orca mcp` cho agent tự điều khiển UI), chia sẻ `node_modules` qua `orca.yaml`, "Design Mode" click DOM → prompt | **TB – Nặng** (WebGL + tab Chromium mỗi worktree) | **+**: Worktree ít thủ tục, BYOS. **–**: Mỗi worktree 1 Chromium rất ngốn RAM. |
| **Zerous** | Local multi-agent IDE orchestrator | **Cô lập `HOME` đa tài khoản**, thanh quota 5h/tuần, cảnh báo xung đột ngữ nghĩa, live Repo Map | **Gọn – TB** | **+**: Giải quyết đúng nỗi đau nhiều tài khoản & đụng độ file. **–**: Mật độ UI power-user lộ ngay từ đầu. |
| **Zed** | Editor thuần Rust (GPUI) + Agent Panel | **Agent Client Protocol (ACP)** JSON-RPC + ACP Registry 1 chạm (cùng JetBrains) + multi-buffer diff | **Nhanh nhất** (`~120–200 MB` RAM, khởi động `100–400 ms`) | **+**: Tức thì, gọn gàng, hỗ trợ Ollama/BYOK. **–**: Chưa mạnh về điều phối đội quân đa-agent. |
| **Cursor** | Fork VS Code (Electron) | Background Agents (tối đa 8 worktree/VM), Bugbot PR reviewer, Best-of-N, phím `Shift+Tab` đổi 4 chế độ | **Nặng** (`600 MB–1.5 GB+` RAM, `2–4s` mở) | **+**: Quen thuộc, `Ask/Plan/Agent/Debug` mượt. **–**: Ngốn RAM, khóa hệ sinh thái & thanh toán. |
| **Windsurf** | Fork VS Code (Electron) | Cascade trajectory, **Flows** tái sử dụng, **Memories** tự sinh xuyên phiên | **Nặng** (Electron) | **+**: Trải nghiệm liền mạch, giảm lặp prompt. **–**: Nặng và phụ thuộc 1 hãng. |
| **AWS Kiro** | Fork VS Code hướng đặc tả (Spec-driven) | Chuỗi tiến hóa `Vibe → Quick Spec → Full Spec` (EARS `requirements → design → tasks` theo sóng) + Agent Hooks | **Nặng** (VS Code fork) | **+**: Thang tăng dần độ phức tạp xuất sắc nhất. **–**: IDE nặng, thiên về AWS/Bedrock. |
| **Google Antigravity** | Editor + **Agent Manager (Mission Control)** | Giao diện **Inbox bất đồng bộ** + **Proof Artifacts** (kế hoạch, walkthrough, bản ghi kiểm chứng) | **Nặng** (IDE) / **TB** (App độc lập) | **+**: Inbox & bằng chứng trực quan xóa nỗi lo của người mới. **–**: Tốn tài nguyên khi kèm browser subagent. |
| **OpenAI Codex Desktop** | Trung tâm điều phối agent (macOS/Win) | Luồng worktree song song (10+), **Cron Automations `.toml` có `memory.md`**, lưu phiên thành `SKILL.md` | **Trung bình** (Desktop app) | **+**: Giao diện luồng sạch, dễ biến thao tác thành Skill. **–**: Chỉ chạy hệ OpenAI. |
| **Claude Desktop / Code** | Tab Code đa phiên + CLI + Remote Control | **6 chế độ quyền** gồm `auto` có AI phân loại, `.worktreeinclude` copy file bí mật, comment diff → agent | **TB** (Desktop) / **Nhẹ** (CLI) | **+**: Chế độ `auto` giảm mỏi tay duyệt quyền. **–**: Chỉ hỗ trợ Anthropic. |
| **Warp (+ Oz)** | Terminal GPU thuần Rust + cloud fleet | Agent Mode tự sửa lỗi lệnh ngay trong terminal + Oz cloud container `/orchestrate` | **Nhanh local** (Rust GPU) | **+**: Mở tức thì, lệnh shell bằng ngôn ngữ tự nhiên. **–**: Tư duy terminal dễ làm người mới e ngại. |
| **JetBrains Air + Junie** | Hạ tầng đa-agent ACP trong JetBrains IDE | Ngữ cảnh phân tích tĩnh **PSI** sâu + ACP đa-agent + gói miễn phí **Junie Lite** | **Rất nặng** (JVM, nhiều GB RAM) | **+**: Tái cấu trúc mã chính xác cao, có gói miễn phí. **–**: Khởi động chậm và ngốn RAM nhất. |
| **VS Code Agent HQ** | Phiên Copilot + agent đối tác trong VS Code | Mục `Agent Sessions` chọn `Current Folder` hoặc `New Worktree` ngay trong VS Code | **Nặng** (Electron) | **+**: Không cần cài app mới cho người dùng VS Code. **–**: Điều phối còn nông, gắn chặt hệ GitHub. |

### 2.2 Nhóm CLI / Headless Agent Harness & Giao thức mở (14 công cụ)

| Công cụ | Runtime / Tốc độ | Cơ chế Harness nổi bật | Đổi mới về Token & Độ tin cậy |
| :--- | :--- | :--- | :--- |
| **Codex CLI** (OpenAI) | **Rust** (`cli`, `core`, `app-server`, `exec-server`); tức thì | Control plane JSON-RPC/WS (`app-server`) + **Starlark `execpolicy` (`.rules`)** + OS sandbox gốc (Seatbelt / Landlock / Win Restricted Token) | Chặn lệnh phá hoại bằng chính sách tất định trước khi chạy shell |
| **Claude Code** | Native/Node CLI; nhanh | **30+ lifecycle hooks tất định** (`SessionStart`, `PreToolUse`, `PostToolUse`, `SubagentStop`), subagent trên worktree, Auto-Memory | Hook ép formatter/bảo mật ngoài LLM; `SKILL.md` tải nội dung theo nhu cầu (*progressive disclosure*) |
| **Goose** (Block / LF AAIF) | **Rust**; rất nhẹ | MCP-first extension host + **Recipes YAML** di động (đa bước, định tuyến subagent) | Tách quy trình chuẩn hóa khỏi trạng thái chat ngẫu hứng |
| **OpenCode** | **Bun/TS** + SQLite nhúng | `opencode serve` (HTTP/WS) + `opencode acp` + **LSP client gốc** trả lỗi biên dịch sau mỗi lần sửa | **Active Context Pruning** (`compress`/`decompress`), nén nền bất đồng bộ, phát hiện vòng lặp chết (*doom-loop*) |
| **Crush** (Charm) | **Go** (Bubble Tea); 1 binary duy nhất | Hậu duệ Go của OpenCode đời đầu; `crush run` headless, LSP+MCP gốc, cấu hình `crushrc` | Khởi động dưới 1 giây; đổi provider giữa phiên không mất ngữ cảnh |
| **Aider** | Python; khởi động TB | **Tree-sitter + Personalized PageRank Repo Map** (~1K token) + tách **Architect/Editor** 2 mô hình | Vòng lặp lint/test tự động + commit nguyên tử; giảm mạnh chi phí model đắt tiền |
| **Pi / Oh-My-Pi** | TypeScript monorepo | **Pi:** tối giản cực đoan (4 tool, prompt `<1K` từ, session dạng cây rẽ nhánh, RPC). **OMP:** 30+ tool, LSP + **DAP debugger**, `ast-grep` | **OMP "hashlines"** (sửa dòng neo theo mã băm) chặn tuyệt đối patch cũ/lệch dòng |
| **Cline / Roo / Kilo Code** | TS (VS Code + CLI/SDK) *(Roo ngừng giữa 2026 → Kilo/Cline)* | **Custom Modes** (Architect/Code/Debug/Ask giới hạn tool) + **Boomerang Tasks** (ủy quyền tác vụ con cô lập) | Cách ly cửa sổ ngữ cảnh của subtask, chỉ trả tóm tắt gọn về luồng cha |
| **Gemini CLI** | Node/TS | **`gemini --acp`** (JSON-RPC stdio, client kiểm soát FS sandbox), headless `-p --output-format json`, gói miễn phí lớn | Quy ước exit-code của hook (`0` = JSON quyết định, `2` = chặn cứng kèm lý do trên stderr) |
| **Amp** (Sourcegraph) | CLI + đồng bộ thread | Subagent chuyên gia **Oracle** để review/suy luận sâu, fork thread (`amp t f`), **Mode Dial** | Tách việc kiểm tra kiến trúc sang Oracle mà không đụng workspace |
| **Factory Droid** | Bun TUI + `droid exec` CI | Định tuyến đa-model BYOK, Custom Droids, multi-agent **Missions** | `droid exec` nối liền phát triển tương tác và tự sửa lỗi trên CI |
| **Atlassian Rovo Dev** | Tích hợp trong `acli` (`acli rovodev`) | Teamwork Graph (Jira/Confluence + repo), tự tạo PR sửa bug từ ticket (~41.98% SWE-bench Full) | Khép kín vòng đời ticket → PR tự động lấy đặc tả tổ chức |
| **Plandex** | **Go**; nhanh | **Cumulative Diff Review Sandbox** — gom sửa đổi nhiều bước để duyệt diff rẽ nhánh trước khi áp dụng | Ngăn code sửa dở làm hỏng working tree |
| **OpenHands / SWE-agent** | Python (Docker/local) | **ACI** (xem file phân trang 100 dòng + kiểm tra cú pháp tức thì) + EventStream + **`LLMSummarizingCondenser`** | Nén lịch sử dài thành bộ nhớ cuốn chiếu trong khi ghim mục tiêu & danh sách file |

**Hệ sinh thái giao thức chuẩn hóa (2025–2026) mà Anvil cần đón đầu:**
- **ACP (Agent Client Protocol):** "LSP cho Coding Agents" (JSON-RPC 2.0 trên stdio/WS, do Zed + JetBrains + Gemini CLI + OpenCode thúc đẩy) — dùng ở **tầng dưới** để `anvild` điều khiển mọi agent CLI thống nhất.
- **MCP (Model Context Protocol):** Chuẩn kết nối công cụ/dữ liệu — `anvild` vừa là **MCP Hub** tái sử dụng cấu hình MCP sẵn có cho mọi engine, vừa là **MCP Server** (`anvil mcp`) để agent ngoài điều khiển Anvil.
- **AG-UI (Agent-User Interaction Protocol):** Luồng sự kiện SSE/WS (`AgUiFrame` đã có trong `core-protocol`) — dùng ở **tầng trên** để mọi UI mỏng hiển thị streaming tool calls, diff và trạng thái tức thì.
- **A2A (Agent-to-Agent):** Chuẩn ủy quyền liên-hệ thống qua Agent Card — dành cho **Level 4 / Enterprise** ở giai đoạn sau.

### 2.3 Ma trận "Học gì – Tránh gì" cho Anvil

| Nên học hỏi & thuần hóa bằng Rust (Steal) | Tuyệt đối tránh để giữ Nhanh – Gọn – Nhẹ & Dễ dùng (Avoid) |
| :--- | :--- |
| **Trải nghiệm Inbox + Proof Artifacts** (*Antigravity, Vibe Kanban*) và nút **Rewind 1 chạm** cho người mới. | **Không** nhúng Electron/VS Code fork hay mở mỗi worktree một cửa sổ Chromium (*Orca, Cursor, Kiro*). |
| **Pre-warmed Worktree Pool (~500 ms)** + chia sẻ cache & `.worktreeinclude` (*Emdash, Orca, Claude Code*). | **Không** buộc người dùng viết script `.setup.sh` hay tạo tay file TOML trước khi chạy câu lệnh đầu tiên (*Superset*). |
| **Thang tiến hóa `Vibe → Quick Spec → Full Spec`** (*Kiro*) & phím `Shift+Tab` 4 chế độ (*Cursor*). | **Không** đổ toàn bộ sidebar/tab Power User (Wave DAG, Quota bars, TOML hooks) lên màn hình người mới (*Zerous, Emdash*). |
| **Native ACP + Tree-sitter PageRank Repo Map + Hashlines + Deterministic Verifier** (*Zed, Aider, OMP, SWE-agent*). | **Không** ép dùng Docker bắt buộc cho chạy cục bộ (*OpenHands*) hay đòi nhập API key ngay khi mở app. |
| **Cô lập `HOME` đa profile + `execpolicy` + Lifecycle Hooks + Cron `memory.md`** (*Zerous, Codex, Claude Code*). | **Không** làm bẩn `.git/refs/heads/` hoặc sinh file config/cache ngay trong thư mục gốc repo người dùng. |

---

## 3. Top 12 Tính năng Tham vọng nhất (Moonshot Features) cho Anvil

Mỗi tính năng dưới đây được thiết kế để tạo cách biệt rõ rệt với thị trường nhưng vẫn tuân thủ nghiêm ngặt ngân sách tài nguyên Pure Rust và ánh xạ trực tiếp vào cấu trúc crate hiện có của Anvil.

### 1. Cầu nối Giao thức Toàn năng (Native ACP Host + MCP Hub + AG-UI Live Stream)
- **Lấy cảm hứng từ:** Zed, JetBrains Air, Gemini CLI, OpenCode, Goose.
- **Cơ chế triển khai bằng Pure Rust:** Xây dựng tầng transport chuẩn hóa (`acp_stdio`, `native_rpc`, `ndjson_stdio`, `http_sse`, `builtin_local`) trong `core-adapters`; tái thiết kế `EngineAdapter::run_turn` để đẩy sự kiện thời gian thực qua `mpsc::Sender<EmittedEvent>` + `CancellationToken` và hỗ trợ `AdapterSessionHandle` cho tiến trình con sống dài hạn. `anvild` vừa đóng vai trò ACP Host (chạy trực tiếp `gemini --acp`, `opencode acp`, `agy acp`, `kiro-cli`), vừa bọc các CLI chưa có ACP bằng Rust shim, vừa tập hợp MCP server cục bộ vào một bộ ghép kênh (*MCP Multiplexer*) để chia sẻ công cụ đồng nhất cho mọi engine, rồi phát luồng `AgUiFrame` thời gian thực qua SSE `/v1/stream`.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Giao tiếp JSON-RPC trên stdio/pipe tốn gần như 0 MB overhead; các tiến trình CLI được khởi chạy lười (*lazy-spawn*) ở lượt đầu tiên và quản lý tập trung qua `AdapterSupervisor` (Windows Job Objects / POSIX process groups) nên không bao giờ rò rỉ tiến trình zombie.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/adapter.rs` (`TransportKind`, `AdapterCapabilities`), `crates/core-protocol/src/events.rs` (`AgUiFrame`, `EventKind`), `crates/core-adapters/src/lib.rs` (`EngineAdapter`) + mới `crates/core-adapters/src/transports/{acp_stdio,native_rpc,ndjson_stdio,http_sse,builtin_local}.rs`, `crates/daemon/src/lib.rs` (thay `AppState::resolve_adapter` bằng `AdapterSupervisor`).

### 2. Hồ Worktree Làm ấm sẵn (~500 ms) + Cấp nước Dependency & Secret Không phình đĩa
- **Lấy cảm hứng từ:** Emdash, Orca (`orca.yaml`), Claude Code (`.worktreeinclude`).
- **Cơ chế triển khai bằng Pure Rust:** `WorktreeManager` duy trì sẵn 1–2 worktree sạch ở trạng thái `--detach` cho mỗi dự án đang hoạt động để cấp phát (`lease`) trong `<500 ms`. Khi cấp phát, Rust tự động phát hiện lockfile (`package.json`, `Cargo.toml`, `pyproject.toml`, `go.mod`) để tối ưu cache an toàn theo từng loại: dùng **NTFS Junction** (Windows, không cần quyền Admin) / symlink chỉ cho cache chỉ đọc (`node_modules`) hoặc CoW clone (`reflink`); **tuyệt đối không symlink/junction các thư mục build khả biến như `target/` hay `.venv`** giữa nhiều worktree chạy song song (gây xung đột khóa Cargo hoặc hỏng môi trường — với Rust build song song dùng `target/` cô lập theo worktree hoặc chia sẻ an toàn qua `sccache`). Đồng thời sao chép các file bí mật không theo dõi Git khớp với `.worktreeinclude` (như `.env*`, `.npmrc`) vào worktree.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Tránh nhân bản hàng GB `node_modules` và loại bỏ thời gian cài lại dependency lặp đi lặp lại, đồng thời tránh hoàn toàn lỗi corrupt build khi chạy song song; dùng trực tiếp lệnh `git` hệ thống chạy trên `tokio::task::spawn_blocking` (không kéo `libgit2`/`openssl`).
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-worktree/src/lib.rs` (`WorktreeManager::allocate`, `LeaseWorktree`, mở rộng thêm `WorktreePool`, `HydrationSpec`, `PortAllocator`, sửa `allocate` dùng `--detach`, thêm `apply_to_root` an toàn và gọi `WorktreeManager::remove` khi dọn rác phiên).

### 3. Bản đồ Mã nguồn Ngoài cây Git (Tree-sitter + PageRank Repo Map) & Proxy LSP/SCIP Lười
- **Lấy cảm hứng từ:** Aider, OpenCode, Crush, Zerous.
- **Cơ chế triển khai bằng Pure Rust:** Tạo crate tùy chọn `crates/core-repomap` dựng đồ thị phụ thuộc ký hiệu (*symbol graph*) lưu ngoài cây Git tại `<data_root>/repomaps/<project_id>/index.sqlite` và rút gọn bằng Personalized PageRank thành bản đồ `~1,000 token` chèn vào `TurnInput` và `HandoffPacket`. **Bản phát hành mặc định (`<15 MB`) tắt `repomap-treesitter`** và dùng bộ trích xuất outline thuần Rust siêu nhẹ kết hợp kết nối lười (*lazy attach*) tới LSP đã cài sẵn trên máy (`rust-analyzer`, `typescript-language-server`, `pyright`, `gopls`) hoặc đọc chỉ mục SCIP có sẵn. Khi người dùng bật feature `repomap-treesitter`, chỉ biên dịch tập grammar tối thiểu hoặc tách sang helper out-of-process để không làm phình `10–25 MB` C-grammar vào lõi `anvild`.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Cập nhật gia tăng (*incremental*) chỉ trên các file trả về từ `ShadowGit::changed_files` sau mỗi lượt; bảo toàn tuyệt đối trần `<15 MB` cho binary phát hành mặc định.
- **Ánh xạ Anvil Crate / Symbol:** Mới `crates/core-repomap` (mặc định OFF sau feature `repomap-treesitter`), `crates/core-worktree/src/lib.rs` (`ShadowGit::changed_files`), `crates/core-protocol/src/session.rs` (`HandoffPacket`), `crates/daemon/src/lib.rs` (cập nhật index trong `create_project` và post-turn hook).

### 4. Cổng Patch Neo Mã băm ("Hashlines") + Vòng lặp Tự kiểm chứng & Tự sửa Tất định
- **Lấy cảm hứng từ:** Oh-My-Pi ("hashlines"), Plandex (Cumulative Diff Sandbox), SWE-agent (ACI), Aider.
- **Cơ chế triển khai bằng Pure Rust:** Trước khi áp dụng sửa đổi hoặc hiện diff cho người dùng, tầng xác minh trong worktree tự chạy kiểm tra nhẹ theo stack nhận diện sẵn (cú pháp/LSP diagnostics → linter → unit test mục tiêu). Mọi thao tác sửa dòng do adapter hỗ trợ đều kiểm tra chữ ký băm nội dung dòng (*hash-anchored patch*) để từ chối tức thì các bản vá cũ/xung đột. Nếu kiểm tra thất bại, `anvild` tự trả lỗi cô đọng lại cho agent với giới hạn số lần thử (*bounded retry*) và bộ phát hiện vòng lặp chết (*doom-loop detector*) trước khi đưa bản vá cộng dồn lên cho người dùng bấm **Apply / Rewind**.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Tận dụng chính compiler/linter cục bộ đã có trên máy (chạy ngoài tiến trình, có timeout cứng), không tốn thêm LLM call để "đoán" lỗi cú pháp; giảm mạnh token lãng phí do agent sửa vòng vo.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-worktree/src/lib.rs` (`ShadowGit::snapshot`, `ShadowGit::diff`), `crates/core-adapters/src/lib.rs` (`TurnInput`, `TurnOutput`), `crates/core-protocol/src/events.rs` (bổ sung `EventKind::VerificationResult`), mới `crates/daemon/src/verifier.rs`.

### 5. Đua Đa-Engine (Best-of-N Race) & Bảng Xếp hạng Thắng cuộc Tất định
- **Lấy cảm hứng từ:** Crystal/Nimbalyst, Cursor Best-of-N, Orca.
- **Cơ chế triển khai bằng Pure Rust:** Với một prompt duy nhất, `anvild` đồng thời phân phối sang `N` engine khác nhau (ví dụ: *Claude Code vs Codex vs Gemini CLI vs Local Ollama*) trên `N` worktree lấy từ pool làm ấm. Khi hoàn tất, bộ verifier tự động chấm điểm từng ứng viên theo tiêu chí khách quan (pass/fail test, số lỗi lint, độ gọn diff, thời gian chạy, chi phí USD) và hiển thị một **Winner Board** duy nhất để người dùng duyệt diff và gộp bản thắng chỉ với 1 chạm.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Nhờ Tokio async concurrency + worktree pool làm ấm sẵn, chạy 2–3 engine song song chỉ tốn vài MB RAM trên `anvild`; các worktree thua cuộc được thu hồi tức thì qua `WorktreeManager::remove`.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/session.rs` (`Session::parent_session_id`), `crates/daemon/src/lib.rs` (`fork_session`, mở rộng `POST /v1/sessions/race`), `crates/core-worktree/src/lib.rs` (`WorktreeManager::fork_from_shadow`, `remove`).

### 6. Đường ống Đặc tả Tiến hóa Ngoài cây Git (`Vibe → Quick Plan → Full Spec`) & Chạy Sóng DAG Song song
- **Lấy cảm hứng từ:** AWS Kiro (`requirements.md → design.md → tasks.md`), JetBrains Junie.
- **Cơ chế triển khai bằng Pure Rust:** Hỗ trợ 3 mức độ cấu trúc phù hợp với độ khó bài toán: `Vibe` (sửa ngay) → `Quick Plan` (danh sách việc gọn) → `Full Spec` (đặc tả EARS thành đồ thị phụ thuộc DAG). `wave_scheduler.rs` phân tích DAG: các tác vụ độc lập chạy song song thành từng "sóng" (*parallel worktree waves*), các tác vụ phụ thuộc chạy tuần tự. Mặc định toàn bộ tài liệu spec lưu trong `spec_waves` của SQLite out-of-tree (**Zero Git Pollution**), và hỗ trợ đọc/xuất tương thích 100% với `.kiro/specs/` khi người dùng muốn.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Tái sử dụng trực tiếp bảng `spec_waves` và 2 hàm `Store::upsert_spec_wave` / `list_spec_waves` đã viết sẵn trong Milestone 1; bộ lập lịch DAG chỉ là vài trăm dòng Rust thuần.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/session.rs` (`SpecWaveState`, `SpecWaveTask`), `crates/core-store/src/lib.rs` (`upsert_spec_wave`, `list_spec_waves`), mới `crates/daemon/src/wave_scheduler.rs` + routes `/v1/projects/{id}/waves`.

### 7. Lá chắn Xung đột Ngữ nghĩa Tiền-bay (`git merge-tree`) & Vệ sinh Git Tuyệt đối
- **Lấy cảm hứng từ:** Zerous (Semantic Conflict Guard), thiết kế Zero Git Pollution của Anvil.
- **Cơ chế triển khai bằng Pure Rust:** Trước khi phóng một sóng tác vụ song song, `anvild` giao cắt tập `predicted_files` (từ kế hoạch/Repo Map) của các task để cảnh báo hoặc tự động tuần tự hóa các cặp task đụng file; đồng thời khóa tuần tự thao tác `.git/index.lock` bên trong daemon. Sau mỗi lượt chạy, `core-worktree` kiểm tra chồng lấn bằng `ShadowGit::changed_files` kết hợp `git merge-tree --write-tree` (gộp thử 3 chiều hoàn toàn trong bộ nhớ, **không chạm working tree**) để phát hiện xung đột ngay khi mới manh nha.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** `git merge-tree --write-tree` chạy chỉ mất vài chục mili-giây và không tạo bất kỳ file tạm hay nhánh rác nào trong repo gốc.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/session.rs` (mở rộng `SpecWaveTask` với `predicted_files`, `touched_files`, `conflict_with`), `crates/core-protocol/src/events.rs` (thêm `EventKind::ConflictDetected`), `crates/core-worktree/src/lib.rs` (thêm `conflict_check(base_sha, branch_a, branch_b)`).

### 8. Cô lập Hồ sơ Môi trường/Tổ chức (`HOME` Isolation) + Sổ cái Hạn mức & Định tuyến Đa-Engine (Architect/Editor + Boomerang)
- **Lấy cảm hứng từ:** Zerous (isolated `HOME` + 5h/weekly quota), Aider (Architect/Editor), Cline/Roo (Boomerang Tasks), Amp (Oracle).
- **Cơ chế triển khai bằng Pure Rust (Tuân thủ tuyệt đối `AGENTS.md` Rule #2):** Cho phép tách biệt các hồ sơ môi trường/tổ chức hợp lệ (`Profile`, ví dụ: *Tổ chức Công việc / Dự án Cá nhân / Tenant Jira Rovo A vs B / BYOK API key riêng*) bằng thư mục `HOME` / `XDG_CONFIG_HOME` / `USERPROFILE` cô lập tại `<data_root>/profiles/<id>/` truyền qua `ProfileContext`. **Ranh giới ToS bất biến:** (a) **Cấm tuyệt đối xoay vòng nhiều tài khoản consumer OAuth để né rate-limit** (theo `AGENTS.md` §3 Rule #2); mỗi profile chỉ tách bối cảnh tổ chức/dự án và đăng nhập qua CLI chính thức bên trong `HOME` sạch của chính nó; (b) thanh hạn mức 5 giờ / hàng tuần tính hoàn toàn từ sổ cái cục bộ `usage_ledger` + trường usage chính thức CLI/ACP + phản hồi `429` quan sát được (không gọi private billing API). Bộ định tuyến `router.rs` hỗ trợ: (a) **Architect/Editor & Boomerang** — dùng mô hình mạnh lập kế hoạch/review rồi giao tác vụ con cho mô hình nhanh hoặc Local LLM thực thi (giảm 60–80% chi phí), (b) phát `EventKind::BudgetWarning` ở ngưỡng 80%, và (c) đề xuất/chuyển mạch **giữa các engine khác nhau** (ví dụ: Frontier BYOK ↔ Local LLM) khi chạm giới hạn.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Cô lập bằng biến môi trường OS tốn 0 MB RAM; tính toán hạn mức là các truy vấn tổng hợp SQLite WAL dưới `1 ms`.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/session.rs` (thêm `Profile`, `UsageRecord`, `RoutingPolicy`, `Session::profile_id`), `crates/core-store/src/lib.rs` (migration `PRAGMA user_version`, thêm bảng `profiles`, `usage_ledger`, `quota_windows`), `crates/core-adapters/src/lib.rs` (`ProfileContext` trong `TurnInput`), mới `crates/daemon/src/router.rs` + routes `/v1/profiles`, `/v1/usage`, `AgUiFrame::QuotaUpdated`.

### 9. Micro-Sandbox Cấp Hệ điều hành + `execpolicy` + Phân quyền Thông minh & Rewind 1 Chạm
- **Lấy cảm hứng từ:** OpenAI Codex CLI (`execpolicy` + OS sandbox), Claude Code (6 chế độ quyền gồm `auto`), Anvil `ShadowGit`.
- **Cơ chế triển khai bằng Pure Rust:** Mở rộng enum `AutonomyTier` trong `core-protocol` (hiện có `ReadOnly`, `Low`, `Medium`, `High`) để bổ sung `SmartAuto` và áp đặt ngay tại `daemon` + `core-adapters` thay vì tin tưởng prompt. Mặc định, `SmartAuto` vận hành bằng **bộ chấm điểm rủi ro/quy tắc tất định viết thuần Rust (`<1 ms`, 0 USD, hoạt động 100% offline/BYOS)**; tùy chọn gọi AI classifier bổ sung luôn tắt mặc định. Ở tầng hệ điều hành, áp dụng sandbox bản địa không cần Docker: **macOS** Seatbelt (`sandbox-exec`), **Linux** `landlock` + seccomp/bubblewrap, **Windows** Job Objects + Restricted Tokens / AppContainer / Win11 MXC. Kết hợp động cơ **`execpolicy` thuần TOML** kèm parser tương thích siêu gọn (`~100 LOC`) đọc trực tiếp khai báo `prefix_rule(...)` trong file `.rules` của Codex (`allow` / `prompt` / `forbid`) — **tuyệt đối không nhúng `starlark-rust`** vào lõi `anvild`. Mọi hành động vượt quyền sẽ tạm dừng phiên (`SessionStatus::NeedsAttention` + `EventKind::ApprovalRequested`) chờ duyệt qua `POST /v1/sessions/{id}/approve`. Mọi lượt chạy đều bọc bởi `ShadowGit::snapshot` trước/sau để tạo thanh trượt **Rewind 1 chạm** an toàn tuyệt đối.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Không cần Docker Desktop (tiết kiệm `2–4 GB` RAM); tránh hoàn toàn `60+` crate và `~4–8 MB` bloat từ Starlark VM; cả `SmartAuto` scorer lẫn `execpolicy` đều đánh giá dưới `1 ms` ngay trong tiến trình Rust.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/session.rs` (bổ sung `AutonomyTier::SmartAuto`, `SessionStatus::NeedsAttention`), `crates/core-protocol/src/events.rs` (`ApprovalRequested`, `ApprovalResolved`), `crates/core-worktree/src/lib.rs` (`ShadowGit::restore`), `crates/daemon/src/lib.rs` (`send_turn`, `POST /v1/sessions/{id}/approve`), mới `crates/core-adapters/src/sandbox.rs` & `execpolicy.rs`.

### 10. Động cơ Lifecycle Hooks Tất định, Công thức Di động (Recipes) & Tự động hóa Định kỳ có Trí nhớ (`memory.md`)
- **Lấy cảm hứng từ:** Claude Code (30+ hooks), Gemini CLI (quy ước exit-code `0`/`2`), AWS Kiro Hooks, OpenAI Codex Desktop (Cron `.toml` + `memory.md`), Goose (YAML Recipes).
- **Cơ chế triển khai bằng Pure Rust:** Vì `anvild` là daemon chạy nền nhẹ (`<25 MB` RAM), nó tự vận hành: (a) **Lifecycle Hooks** (`SessionStart`, `PreToolUse`, `PostToolUse`, `PreCommit`, `TaskComplete`) theo hợp đồng exit-code tất định (`0` = cho phép/chèn JSON, `2` = chặn cứng kèm lý do), mặc định tự gắn formatter phát hiện sẵn (`rustfmt`, `prettier`, `ruff`); (b) **Workflow Recipes** dạng TOML/YAML di động làm nền cho 3 nút bấm 1 chạm của người mới (*Sửa lỗi nhanh*, *Xây tính năng*, *Review PR*); và (c) **Cron Automations** (phân loại test lỗi ban đêm, nâng cấp thư viện, review PR tự động) đi kèm file `memory.md` lưu ngoài cây Git giúp agent nhớ phát hiện cũ và không bao giờ spam trùng lặp.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Bộ lập lịch cron nhẹ chạy trên timer `tokio::time`, không cần dịch vụ hàng đợi ngoài hay tiến trình Node chạy ngầm.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/adapter.rs` / `session.rs` (thêm `WorkflowPreset`, `HookConfig`, `AutomationJob`), `crates/core-store/src/lib.rs` (bảng `automations`), mới `crates/daemon/src/hooks.rs` & `crates/daemon/src/scheduler.rs`.

### 11. Duyệt Diff Kèm Bình luận Trực tiếp + Gói Bằng chứng Kiểm chứng (Proof Bundle) & Thanh tra Trình duyệt Zero-Bloat
- **Lấy cảm hứng từ:** Conductor, Vibe Kanban, Claude Desktop (inline diff comments), Google Antigravity (Proof Artifacts), Orca (Design Mode).
- **Cơ chế triển khai bằng Pure Rust:** Mỗi phiên hoàn tất tự động xuất một **Proof Bundle** gọn nhẹ gồm: tóm tắt diff, biên lai mã thoát lệnh test/lint thực tế, và tùy chọn ảnh chụp màn hình. Trên giao diện mỏng (Web/Tauri), bôi đen bất kỳ đoạn diff nào và gõ nhận xét sẽ gửi payload có cấu trúc `{file, hunk, line_range, comment}` trực tiếp về phiên agent đang sở hữu worktree. Khi cần chỉnh giao diện web, thay vì nhúng mỗi worktree 1 trình duyệt Chromium (bẫy RAM của Orca), Anvil kết nối lười qua **Chrome DevTools Protocol (CDP)** tới chính Chrome/Edge đang mở sẵn của người dùng để click phần tử DOM → gửi HTML/CSS + ảnh cắt thẳng vào prompt.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** Trình duyệt chạy ngoài tiến trình và chỉ kết nối khi người dùng bấm nút Inspect; Proof Bundle chỉ là JSON + Markdown vài KB lưu trong `core-store`.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-protocol/src/api.rs` (thêm `DiffCommentRequest`, `ProofBundle`), `crates/core-worktree/src/lib.rs` (`ShadowGit::diff`), `crates/daemon/src/lib.rs` (`POST /v1/sessions/{id}/review-comment`), và tầng thin UI (`apps/desktop` hoặc feature `embedded-ui`).

### 12. Control Plane Tự lái (`anvil --json` & `anvil mcp`) + Phiên Dạng Cây Rẽ nhánh & Bộ nén Ngữ cảnh Chạy nền
- **Lấy cảm hứng từ:** Orca (`orca mcp`), Warp Oz, Pi (branchable tree sessions), OpenHands (`LLMSummarizingCondenser`) / OpenCode (Active Context Pruning).
- **Cơ chế triển khai bằng Pure Rust:** Đảm bảo tương đương 1:1 giữa UI, CLI (`anvil <cmd> --json`), và một MCP Server tích hợp sẵn (`anvil mcp` qua stdio) để bất kỳ agent giám sát hay IDE bên ngoài (Zed, VS Code, Claude Desktop) nào cũng có thể tự gọi `anvild` cấp worktree, chạy verifier, đọc diff và rẽ nhánh phiên. Trong `core-store`, các lượt hội thoại được liên kết dạng cây rẽ nhánh (*branchable tree*) gắn với `shadow_sha`, đi kèm bộ nén ngữ cảnh bất đồng bộ (*rolling condenser*) chạy nền khi hội thoại dài để ghim mục tiêu/file chính mà không làm đơ luồng SSE.
- **Vì sao vẫn Nhanh – Gọn – Nhẹ:** `anvil mcp` chỉ là một lệnh con mỏng trong chính binary `anvil` ánh xạ thẳng tới HTTP/IPC của `anvild`; bộ nén chạy nền chỉ kích hoạt khi vượt ngưỡng token cấu hình.
- **Ánh xạ Anvil Crate / Symbol:** `crates/core-store/src/lib.rs` (thêm `parent_event_seq` / nhánh trên bảng `events`), `crates/cli/src/main.rs` (cờ toàn cục `--json`, lệnh con `anvil mcp` và `anvil exec`), `crates/daemon/src/lib.rs` (nền nén ngữ cảnh bất đồng bộ).

---

## 4. Kiến trúc "Nhanh – Gọn – Nhẹ" (Performance, Footprint & Hygiene Budget)

Để Anvil thực sự vượt xa các công cụ Electron nặng nề và luôn giữ trải nghiệm tức thì ở cả 4 cấp độ người dùng, mọi Pull Request phải tuân thủ ngân sách định lượng và kế hoạch tối ưu hóa Rust/Cargo cụ thể sau đây (đúc kết trực tiếp từ kiểm toán codebase `#5`):

### 4.1 Ngân sách Hiệu năng & Tài nguyên (Quantitative Targets)

| Chỉ số | Mục tiêu Cứng (Budget) | So sánh với đối thủ điển hình |
| :--- | :--- | :--- |
| Kích thước binary `anvild` (core release, không bật UI/treesitter) | **< 15 MB** (mục tiêu lý tưởng `8–12 MB`) | Electron ADE/IDE fork: `150–400+ MB` |
| Kích thước binary `anvil` CLI (release) | **< 4 MB** | Node/Bun CLI + runtime: `50–120 MB` |
| RAM nhàn rỗi của `anvild` (chưa spawn agent) | **< 25 MB** | Cursor/Windsurf/Kiro: `600 MB – 1.5 GB+` |
| Tổng RAM (`anvild` + Thin UI Web/Tauri) | **< 100 MB** | Orca/Antigravity/JetBrains: `1 – 4 GB` |
| Thời gian khởi động lạnh `anvild` | **< 50 ms** | VS Code/Electron forks: `2,000 – 4,000 ms` |
| Quét tự động lần đầu (*Silent Preflight Scan*) | **Phase 1: < 200 ms** (0 subprocess, mở UI tức thì)<br>**Phase 2: 1–3 s nền** (healthcheck/WSL đẩy qua SSE) | Cấu hình thủ công: `10–30 phút` |
| Cấp phát Worktree từ pool làm ấm | **< 500 ms** | `git clone` + `npm install`: `30–180 giây` |
| Độ trễ đẩy frame SSE `/v1/stream` dưới tải song song | **< 5 ms** (p99) | Không bị nghẽn bởi `git`/SQLite blocking |
| Zero Git Pollution & Zero Telemetry | **0 byte** rác vào repo; **0 request** telemetry | 100% cục bộ, kiểm chứng được |

### 4.2 Tối ưu Hóa Cargo/Rust & Sửa lỗi Vệ sinh Hệ thống (Từ Kiểm toán Codebase `#5`)

1. **Bổ sung bí danh cờ `--port <u16>` thân thiện (`crates/daemon/src/main.rs:12-13`):**
   - `README.md` đã được đồng bộ sang `--bind 127.0.0.1:7700`, tuy nhiên người dùng mới vẫn quen gõ `--port 7700`.
   - **Giải pháp:** Bổ sung `--port <u16>` làm bí danh thân thiện trên `anvild` (tự ghép thành `127.0.0.1:<port>` khi không truyền `--bind`), giữ nguyên `--bind` cho Level 4/SSH.
2. **Loại bỏ mặc định bám chặt CWD (`--data-dir .anvil-dev` và `--adapters-dir adapters`):**
   - **Thư mục dữ liệu chuẩn OS:** Chuyển mặc định `--data-dir` sang thư mục dữ liệu ứng dụng chuẩn của hệ điều hành (`%LOCALAPPDATA%\anvil` trên Windows, `~/Library/Application Support/anvil` trên macOS, `~/.local/share/anvil` trên Linux) để không bao giờ tạo thư mục `.anvil-dev` làm rác thư mục hiện hành.
   - **Nhúng sẵn manifest mặc định bằng `include_str!`:** Trong `crates/core-adapters`, nhúng toàn bộ 7+ file `adapters/*.adapter.toml` mặc định ngay vào binary bằng `include_str!`, sau đó mới nạp lớp phủ tùy biến từ `<config_dir>/anvil/adapters/*.adapter.toml`. Nhờ đó `anvild` chạy được từ **bất kỳ thư mục nào** với phân phối 1 file duy nhất (*single-binary zero-config*).
3. **Thu gọn `tokio` và các Cargo features đang bật dư thừa (root `Cargo.toml`):**
   - Thay `tokio = { features = ["full"] }` bằng tập feature tối thiểu theo từng crate:
     - `anvil-daemon`: `rt-multi-thread`, `macros`, `net`, `sync`, `time`, `process`, `io-util`, `signal`.
     - `anvil-adapters`: `process`, `io-util`, `sync`, `time`.
   - Rà soát 3 feature đang bật nhưng chưa dùng: `axum/ws` (chỉ bật khi mở route `/v1/ws`), `tower-http/trace` (gắn thực tế vào `build_router` hoặc bỏ), `tracing-subscriber/json` (chỉ bật khi hỗ trợ `--log-format json`).
4. **Giảm béo triệt để cho `crates/cli` (`anvil`):**
   - Hiện `crates/cli` đang kéo toàn bộ `reqwest` (`rustls-tls`, `stream`) + `tokio` (`full`) chỉ để gọi vài API HTTP tuần tự lên `127.0.0.1:7700`.
   - **Giải pháp:** Thay `reqwest` trong `cli` bằng một HTTP/1.1 client siêu nhẹ thuần Rust (không kéo `rustls` cho kết nối loopback mặc định, hoặc giao tiếp trực tiếp qua **Unix Domain Socket / Windows Named Pipe** với HTTP fallback). Giảm mạnh cả thời gian biên dịch lẫn dung lượng binary `anvil`. (Di chuyển `reqwest` vào `core-adapters` phía sau feature flag cho transport `http_sse`/`builtin_local`.)
5. **Bổ sung `[profile.release]` vào root `Cargo.toml`:**
   ```toml
   [profile.release]
   opt-level = "s"       # Tối ưu dung lượng binary phân phối (hoặc "z" khi cần siêu nhỏ)
   lto = "thin"          # Tối ưu liên-crate mà vẫn giữ thời gian build hợp lý
   codegen-units = 1
   strip = "symbols"
   panic = "abort"
   ```
6. **Gỡ toàn bộ Blocking I/O khỏi Tokio Worker Threads:**
   - Hiện `Store` (`Arc<Mutex<Connection>>`) và các lệnh `std::process::Command` gọi `git` trong `core-worktree` đang chạy đồng bộ trực tiếp bên trong các `axum` handler bất đồng bộ.
   - **Giải pháp:** Chuyển toàn bộ thao tác `git` sang `tokio::process::Command` hoặc `tokio::task::spawn_blocking`, và chuyển `Store` sang một luồng ghi chuyên biệt (*dedicated single writer thread*) kết hợp nhóm đọc WAL (*WAL reader pool*) để luồng SSE `/v1/stream` luôn giữ độ trễ dưới mili-giây ngay cả khi nhiều sóng worktree chạy song song.
7. **Sửa lỗi rò rỉ nhánh Git trong `WorktreeManager::allocate` (`crates/core-worktree/src/lib.rs:178-191`):**
   - Hiện `allocate` tạo nhánh `anvil/wt-<id>` trực tiếp vào `.git/refs/heads/` của repo người dùng. Đổi sang tạo worktree ở chế độ `--detach` (hoặc dọn sạch ref namespaced khi `remove`) để đạt chuẩn **Zero Git Pollution 100%**.
8. **Chặn sớm lỗ hổng Localhost RCE (`CorsLayer::permissive()` tại `crates/daemon/src/lib.rs:138`):**
   - Hiện `build_router` dùng `CorsLayer::permissive()` không có xác thực — nếu mở chạy live adapter ở Milestone 2 mà giữ nguyên sẽ cho phép bất kỳ tab trình duyệt độc hại nào gửi request thực thi lệnh vào `127.0.0.1:7700` (*drive-by localhost RCE*).
   - **Giải pháp (bắt buộc ngay Milestone 1.5, trước khi chạy live adapter):** Thay bằng danh sách CORS allowlist chặt + tự động sinh bearer token cục bộ tại `<data_dir>/daemon.token` (quyền `0600` trên Unix / ACL chỉ chủ sở hữu trên Windows). `anvil` CLI và Thin UI tự động đọc file token này nên giữ **100% Zero-Config UX** mà vẫn khóa chặt bảo mật.
9. **Feature-Gate mọi thành phần nặng, Cấm Bloat ngầm & Bảo tồn những lựa chọn tốt đang có:**
   - Đưa tất cả module tùy chọn vào Cargo features (mặc định **OFF** trong binary `<15 MB`): `repomap-treesitter` (tránh `10–25 MB` C-grammar), `embedded-ui`, `local-llm`, `tui`, `os-sandbox`.
   - **Cấm tuyệt đối kéo `starlark-rust`** (`60+` crates, `~4–8 MB` bloat) vào lõi `anvild` — dùng `execpolicy` TOML thuần + parser `~100 LOC` cho `prefix_rule(...)`.
   - **Giữ nguyên các quyết định kỹ thuật rất chuẩn từ Milestone 1:** `rusqlite` với `bundled` (không phụ thuộc thư viện hệ thống, 1 file DB WAL), `thiserror 2.0`, `uuid v7` (khóa chính theo thứ tự thời gian cực tối ưu cho B-tree SQLite), và gọi hệ thống `git` CLI (tránh kéo C-build nặng của `libgit2`/`openssl`).

---

## 5. Hệ thống Zero-Config & Auto-Integration (Trải nghiệm 30 giây đầu tiên)

Mục tiêu: **Một người mới tải Anvil về, gõ `anvil` (hoặc mở app) trong bất kỳ thư mục nào, không phải cấu hình TOML, không phải nhập API key, không phải mở 2 cửa sổ terminal, và thấy kết quả đầu tiên trong vòng 30 giây.**

### 5.1 Luồng Trải nghiệm 30 Giây Đầu Tiên

```mermaid
flowchart TD
    S0["0s: Người dùng gõ 'anvil' hoặc kéo thả thư mục vào UI"] --> S1["1s: CLI tự phát hiện hoặc auto-spawn anvild ở nền (tự đọc daemon.token)"]
    S1 --> S2["1.2s: Preflight Phase 1 <200ms (0 subprocess: PATH, config, Local LLM TCP, CWD) + Phase 2 chạy nền (healthcheck/WSL -> SSE)"]
    S2 --> S3["3s: Hiển thị thẻ 'Sẵn sàng ngay' — tự chọn Engine tốt nhất đã đăng nhập (BYOS/Local)"]
    S3 --> S4["5s: Tự nhận diện Stack + Test + Rules (AGENTS.md/MCP) + Cấp Sandbox cô lập (Worktree hoặc Out-of-Tree Copy cho thư mục non-Git)"]
    S4 --> S5["10s: Người dùng gõ yêu cầu bằng ngôn ngữ tự nhiên (kèm huy hiệu 'Sandbox An toàn — 1-Click Rewind')"]
    S5 --> S6["<30s: Streaming tiến độ dễ hiểu -> Xem Diff gọn -> Bấm Apply hoặc Rewind 1 chạm"]
```

- **Khắc phục triệt để 4 rào cản lớn của Milestone 1:**
  1. `anvil` CLI **tự động khởi chạy nền `anvild`** và tự đọc `<data_dir>/daemon.token` nếu daemon chưa bật (xóa bỏ cảnh 2 terminal + lỗi kết nối `reqwest` thô).
  2. Tự động gắn dự án từ thư mục hiện hành (CWD) thông qua `POST /v1/onboarding/quick-start` (xóa bỏ quy trình 5 bước copy-paste UUIDv7).
  3. **Huy hiệu trấn an an toàn (*Safety Reassurance Badge*):** Luôn hiển thị rõ *"Sandbox cô lập đang bật — File gốc của bạn chưa bị đụng vào cho tới khi bạn bấm Áp dụng (Apply) · Hoàn tác 1 chạm"*.
  4. **Hỗ trợ thư mục chưa khởi tạo Git mà vẫn giữ 100% cô lập:** Vì `git worktree add` chỉ chạy trên repo Git, khi người dùng mở một thư mục không có `.git` (hiện báo lỗi `NotAGitRepo`), Anvil **không chỉnh sửa trực tiếp tại chỗ (*in-place*)** mà tạo một bản sao/CoW cô lập ngoài cây tại `<data_root>/worktrees/<id>` (loại trừ `SHADOW_EXCLUDES`) gắn với `ShadowGit`, và chỉ ghi ngược các thay đổi đã duyệt về thư mục gốc khi người dùng bấm/gõ `anvil apply` (kèm tùy chọn 1 chạm `git init`). Nhờ đó cam kết *"File gốc chưa bị đụng vào"* đúng tuyệt đối cho cả thư mục có và không có Git.

### 5.2 Checklist Bộ Quét Tiền-bay 2 Pha (`PreflightScanner`)

Để vừa đạt độ trễ mở màn hình tức thì `<200 ms` vừa xác thực chính xác phiên bản/WSL (vốn mất `500–1,500+ ms` trên Windows cho Node/Python CLI hoặc khởi động lạnh `wsl.exe`, với `timeout_ms = 3000` trong manifest), `PreflightScanner` chạy theo **kiến trúc 2 pha chỉ-đọc (*read-only*)**, mọi hành động nhập cấu hình đều minh bạch và cho phép người dùng chọn lọc (*opt-in*):
- **Pha 1 — Instant Scan (`<100–200 ms`, 0 subprocess, mở UI ngay):** tra cứu binary trong `PATH` / shim thuần filesystem, kiểm tra tồn tại file cấu hình/auth chỉ-đọc, quét TCP/HTTP song song `100 ms` tới các cổng Local LLM cục bộ, và đọc nhanh stack/rules ở CWD.
- **Pha 2 — Background Verification (`1–3 s` bất đồng bộ, đẩy cập nhật qua SSE `/v1/stream`):** chạy song song `HealthcheckConfig` (`--version`), `gh auth status`, và dò binary trong WSL (`wsl.exe`) rồi cập nhật trạng thái từng engine từ `Detected` → `Ready` / `NeedsAuth` / `WslRequired` / `VersionMismatch`.

#### A. Phát hiện Agent CLI đã cài (`PATH`, shims & phát hiện WSL trên Windows)
- **Pha 1 (tra cứu filesystem `PATH`/shims)** → **Pha 2 (xác thực nền theo `HealthcheckConfig`)** cho:
  `claude`, `codex`, `gemini`, `acli` (kiểm tra `acli rovodev`), `kiro-cli`/`kiro`, `agy` (Antigravity), `opencode`, `crush`, `aider`, `goose`, `amp`, `droid`, `pi`/`omp`, `plandex`, `gh` (GitHub CLI / PRs), `git`.
- Trên **Windows**, nếu `BinaryConfig::windows_prefer_wsl = true` và binary không có trên Windows `PATH`, Pha 2 kiểm tra trong WSL ở nền; nếu có, `PreflightScanner` tự đánh dấu trạng thái `WslAvailable` và tự bọc lệnh qua `wsl.exe` thay vì báo lỗi thiếu binary.

#### B. Phát hiện Trạng thái Đăng nhập (BYOS) & File Cấu hình sẵn có
*(Quy ước: trên Windows/macOS, bộ quét kiểm tra **cả hai** vị trí — thư mục cấu hình gốc OS như `%APPDATA%` / `%LOCALAPPDATA%` / `~/Library/Application Support` VÀ `~/.config/<app>` vì các CLI như OpenCode, Crush, Amp thay đổi đường dẫn khi chưa đặt `XDG_CONFIG_HOME` — ưu tiên tái sử dụng gói đăng ký có sẵn, không bao giờ ép nhập API key)*

> **Nguyên tắc tuân thủ ToS & Quyền riêng tư (Strict BYOS Guardrail):** `PreflightScanner` chỉ kiểm tra **sự tồn tại** của file cấu hình/trạng thái đăng nhập hoặc gọi lệnh healthcheck chính thức của chính CLI đó (như `gh auth status`), và ủy quyền thực thi trực tiếp cho binary CLI nguyên bản của nhà cung cấp. Anvil **tuyệt đối không đọc trộm, giải mã, sao chép hay làm proxy cho consumer OAuth token/cookie** của bất kỳ hãng nào.

| Công cụ | Đường dẫn cấu hình / Auth cần kiểm tra (Read-Only) |
| :--- | :--- |
| **Claude Code** | `~/.claude.json`, `~/.claude/settings.json`, `./.mcp.json`, `./CLAUDE.md` |
| **Codex CLI** | `~/.codex/config.toml`, `~/.codex/rules/*.rules`, `./.codex/` |
| **Gemini CLI** | `~/.gemini/settings.json`, `./.gemini/settings.json`, `./GEMINI.md` |
| **Atlassian Rovo Dev** | `~/.rovodev/` |
| **OpenCode** | `~/.config/opencode/opencode.json[c]` (và `%APPDATA%\opencode\` trên Win), `./opencode.json`, `./.opencode/` |
| **Crush** | `~/.config/crush/crushrc` (cũ: `crush.json`; kèm `%LOCALAPPDATA%\crush\` / `%APPDATA%\crush\` trên Win), `./.crushrc` |
| **Goose** | `~/.config/goose/config.yaml` (macOS/Linux), `%APPDATA%\Block\goose\config\config.yaml` (Win) |
| **Aider** | `~/.aider.conf.yml`, `./.aider.conf.yml` |
| **Amp** | `~/.config/amp/settings.json[c]` (và `%APPDATA%\amp\` trên Win), `./.amp/settings.json` |
| **Factory Droid** | `~/.factory/settings.json` |
| **Kiro** | `~/.kiro/settings/mcp.json`, `./.kiro/settings/mcp.json`, `./.kiro/steering/` |
| **Antigravity** | `~/.gemini/antigravity/` |

#### C. Phát hiện Local LLM đang chạy (Pha 1: Quét TCP/HTTP cục bộ song song, timeout `100 ms`)
- **Ollama:** `127.0.0.1:11434` (`GET /api/tags`, `/v1/models`)
- **LM Studio:** `127.0.0.1:1234` (`GET /v1/models`)
- **Jan:** `127.0.0.1:1337` (`GET /v1/models`)
- **vLLM / oMLX (Apple Silicon MLX server, đồng bộ với `adapters/local.adapter.toml`):** `127.0.0.1:8000` (`GET /v1/models`, hỗ trợ cổng tùy chỉnh qua cấu hình)
- **llama.cpp (`llama-server`) / LocalAI:** `127.0.0.1:8080` (và cổng mới `9931` của `llama-server`)

#### D. Tự động Nhập MCP Server, Agent Skills (`SKILL.md`) & Quy ước Repo (`ContextImporter`)
- **Nguồn MCP từ các Editor/App khác (đọc & hợp nhất vào MCP Hub của `anvild`):**
  - *Claude Desktop:* `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) | `%APPDATA%\Claude\claude_desktop_config.json` (Win) | `~/.config/claude/claude_desktop_config.json` (Linux)
  - *Cursor:* `~/.cursor/mcp.json`, `./.cursor/mcp.json`, `./.cursor/rules/`
  - *VS Code / Copilot:* `./.vscode/mcp.json`, User `mcp.json` tại `~/Library/Application Support/Code/User/mcp.json` (macOS) | `%APPDATA%\Code\User\mcp.json` (Win) | `~/.config/Code/User/mcp.json` (Linux)
  - *Windsurf:* `~/.codeium/windsurf/mcp_config.json`
- **Nguồn Agent Skills (`SKILL.md` — Progressive Disclosure: chỉ nạp `name + description` lúc khởi động, chỉ đọc toàn văn khi khớp tác vụ):**
  - Toàn cục & dự án: `~/.agents/skills/`, `./.agents/skills/`, `~/.claude/skills/`, `./.claude/skills/`, `~/.codex/skills/`, `./.codex/skills/`, `~/.gemini/skills/`, `~/.kiro/skills/`.
- **Quy ước dự án (Repo Instructions — đọc chỉ-đọc ngay ngày đầu):**
  - `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.cursorrules`, `.cursor/rules/`, `.kiro/steering/`, `.windsurfrules`, `.github/copilot-instructions.md`.

#### E. Tự động Nhận diện Stack, LSP, Bộ kiểm chứng & Editor trên máy
- **Suy luận từ file gốc dự án:** `Cargo.toml` (Rust), `package.json` (JS/TS), `pyproject.toml`/`requirements.txt` (Python), `go.mod` (Go) → tự động điền sẵn: (1) lệnh kiểm tra lint/test mặc định, (2) chiến lược cache an toàn (NTFS Junction/symlink/reflink cho `node_modules` chỉ đọc; cô lập `target/` hoặc gợi ý `sccache` cho Rust build song song), (3) mẫu copy `.env*`.
- **Phát hiện LSP & Toolchain:** `rust-analyzer`/`cargo`, `typescript-language-server`, `pyright`/`ruff`/`pytest`, `gopls`, `clangd`, `biome`/`prettier`/`eslint`.
- **Phát hiện Editor & Git/GH:** `code`, `cursor`, `zed`, và `gh auth status` để kích hoạt ngay nút *"Mở trong Editor"* và *"Tạo PR 1 chạm"*.

### 5.3 Thiết kế API & Lệnh Hỗ trợ Zero-Config
- **`core-protocol`:** Bổ sung `ProbeConfig` (HTTP probe URLs, đường dẫn config/MCP), `PreflightReport`, và `EngineStatus` (`Ready`, `MissingBinary`, `NeedsAuth`, `WslRequired`, `VersionMismatch`).
- **`core-adapters`:** Thêm `probe.rs` (`PreflightScanner`) và `context_importer.rs` (`ContextImporter`).
- **`daemon`:** Bổ sung `GET /v1/preflight` và `POST /v1/onboarding/quick-start` (tự đăng ký CWD + chọn engine tốt nhất đang `Ready`, ưu tiên engine đã đăng nhập miễn phí/BYOS như Gemini CLI / Claude Code / Codex / Local LLM).
- **`cli`:** Bổ sung `anvil doctor` (chẩn đoán trực quan có màu sắc và gợi ý cài đặt ngắn gọn) và `anvil init` (thiết lập tự động 1 bước không hỏi rườm rà).

---

## 6. Phân cấp Tính năng theo 4 Trình độ Người dùng (Progressive Disclosure Architecture)

**Nguyên tắc vàng của UI/CLI Anvil:** *Không bao giờ hiển thị tab thanh bên, tham số khó hiểu hay thuật ngữ hạ tầng (worktree, SHA, TOML, MCP, ACP) khi người dùng chưa phát sinh nhu cầu thực tế.* Mọi độ phức tạp được tiết lộ **đúng lúc theo ngữ cảnh (just-in-time)**, nhưng vẫn luôn có thể chuyển tầng chủ động bằng một lệnh chuẩn duy nhất `anvil tier <1|2|3|4|beginner|daily|orchestrator|hacker>` (tách bạch hoàn toàn với lệnh `anvil profile` dành riêng cho quản lý đa hồ sơ `HOME` ở Level 3), lưu trữ bền vững trong bảng `settings` của SQLite (`UxMode`: `Beginner`, `Daily`, `Orchestrator`, `Hacker` qua `GET/PUT /v1/settings` và `GET /v1/presets`).

### 6.1 Ma trận Phân cấp 4 Trình độ

| Chiều thiết kế | Level 1: Cơ bản / Người mới (*Safe Solo Assistant*) | Level 2: Daily Dev (*Structured Builder*) | Level 3: Power Orchestrator (*Fleet Commander*) | Level 4: Hacker / Enterprise (*Scriptable Control Plane*) |
| :--- | :--- | :--- | :--- | :--- |
| **Triết lý & Mục tiêu** | Zero jargon, an toàn tuyệt đối, chạy ngay `<30s`, cảm giác như trợ lý 1-1 đáng tin cậy. | Nhanh, có cấu trúc, review diff mượt, tích hợp Git/PR và Editor quen thuộc. | Điều phối nhiều agent song song, tối ưu chi phí/quota, quy trình Spec & tự động hóa. | Toàn quyền lập trình, headless CI/remote, mở rộng giao thức và chính sách bảo mật cứng. |
| **UI mặc định hiển thị** | • 1 ô nhập yêu cầu duy nhất + 3 nút gợi ý (*Sửa lỗi*, *Thêm tính năng*, *Giải thích/Review*)<br>• Tiến độ tiếng Việt/Anh dễ hiểu (`Đang lên kế hoạch → Đang sửa → Đang kiểm tra → Sẵn sàng`)<br>• Tóm tắt Diff đơn giản + nút **Apply** / **Rewind**<br>• Công tắc tùy chọn *"Lập kế hoạch trước"* | • Toàn bộ Level 1 + phím `Shift+Tab` xoay 4 chế độ (`Ask / Plan / Build / Debug`)<br>• **Bình luận trực tiếp trên Diff → Agent**<br>• Danh sách việc **Quick Spec**<br>• Nút **Tạo PR 1 chạm (`gh`)** & **Mở trong Editor**<br>• Ngăn terminal gập gọn (1 click) | • **Bảng Kanban / Mission Control** nhiều phiên<br>• **Best-of-N Race** so sánh đa-engine<br>• **Full EARS Spec + Parallel Wave DAG**<br>• **Cảnh báo Xung đột Ngữ nghĩa**<br>• **Đa Profile (`HOME`) & thanh Quota 5h/tuần**<br>• Lifecycle Hooks & Cron Automations `.toml` | • Quản lý `*.adapter.toml` & **ACP Registry** tùy biến<br>• Bộ chỉnh sửa chính sách `execpolicy` (TOML + `.rules`) & OS Sandbox<br>• Gắn daemon từ xa qua SSH/Loopback Token<br>• Bảng kiểm toán chi phí (*Audit Trail*), ngân sách cứng & A2A |
| **Lệnh CLI & Đầu ra** | `anvil` (tương tác), `anvil ask "<yêu cầu>"`, `anvil apply`, `anvil rewind`, `anvil doctor`, `anvil tier`<br>• *Đầu ra:* Văn bản định dạng đẹp, không lộ UUID hay SHA 40 ký tự. | `anvil plan`, `anvil diff`, `anvil pr`, `anvil open`, `anvil watch`, `anvil session list` (dùng tên ngắn thay vì UUID). | `anvil race`, `anvil wave run`, `anvil profile add/switch`, `anvil usage`, `anvil session fork --engine ...`, `anvil hook`. | `anvil --json <mọi lệnh>`, `anvil mcp` (stdio server), `anvil exec` (headless CI), `anvild --bind ...`, kiểm soát trực tiếp `/v1/*` & `*.adapter.toml`. |
| **Mặc định An toàn & Tự chủ** | `AutonomyTier::Low` + Sandbox cô lập + tự động chụp `ShadowGit` trước/sau mỗi lượt. Mọi lệnh nguy hiểm đều hỏi bằng ngôn ngữ dễ hiểu. | `AutonomyTier::Medium` (tự động sửa file trong worktree, hỏi khi chạy lệnh hệ thống/git push) + Verifier tự chạy test/lint. | `AutonomyTier::SmartAuto` (mặc định dùng bộ chấm điểm rủi ro tất định `<1 ms` viết bằng Rust, 0 USD; AI classifier tắt mặc định) + giới hạn ngân sách (`budget_limit_usd`) + cảnh báo 80% + Conflict Guard. | `AutonomyTier::High` / `dontAsk` có bảo vệ bằng **OS Sandbox + TOML/`.rules` `execpolicy`** (không dùng Starlark VM) + circuit-breaker chi phí bắt buộc. |
| **Độ phức tạp được ẨN đi** | Worktree, nhánh Git, Raw PTY, mã engine, UUID/SHA, Multi-Profile, TOML, MCP, Quota, Wave DAG. | Đua đa-engine (Best-of-N), Wave DAG song song, Multi-Profile `HOME`, Cron `.toml`, Lifecycle Hooks. | Chi tiết hạ tầng ACP/MCP thô, cấu hình remote daemon, `execpolicy` nâng cao, A2A enterprise. | Không ẩn gì — mở toàn bộ Control Plane (vẫn sạch sẽ nhờ truy cập chủ yếu qua CLI/config). |
| **Kích hoạt nâng cấp theo ngữ cảnh (Upgrade Trigger)** | • Bật *"Lập kế hoạch trước"*, bấm xem full diff chi tiết hoặc bấm *"Mở trong Editor"* → mở khóa dần công cụ Level 2.<br>• Gửi tác vụ thứ 2 trong khi tác vụ 1 đang chạy → mặc định xếp hàng an toàn ở Level 1–2, đồng thời gợi ý tùy chọn mở chế độ chạy song song (Level 3 Mission Control). | • Chạm giới hạn tốc độ (`429`/quota) → tự bật bộ chuyển Profile/Engine dự phòng (Level 3).<br>• Hoàn tất chuỗi prompt nhiều bước → gợi ý: *"Lưu thành Skill / Recipe tái sử dụng?"* | • Bật tích hợp CLI/API, thêm custom adapter hoặc kết nối máy chủ từ xa → mở khóa công cụ Level 4. | Luôn sẵn sàng trực tiếp qua CLI (`--json`, `mcp`, `exec`) hoặc file config mà không làm rối GUI của Level 1–3. |

### 6.2 Cải tiến Ergonomics cho `anvil` CLI (Phá bỏ rào cản 5 bước của Milestone 1)
- **Trước đây (Milestone 1):** `anvild` (terminal 1) → `anvil project add` → copy UUID → `anvil session new --project <uuid> --engine mock` → copy UUID → `anvil session send <uuid> "..."` → nhận JSON thô.
- **Mục tiêu mới (Level 1–2 làm mặc định, Level 4 dùng `--json`):**
  ```bash
  # Level 1: 1 lệnh duy nhất từ bất kỳ thư mục nào (tự bật anvild, tự gắn CWD, tự chọn engine Ready)
  anvil ask "Sửa lỗi crash khi giỏ hàng rỗng và viết unit test"
  anvil rewind           # Hoàn tác về bước trước đó (không cần nhớ SHA 40 ký tự)
  anvil apply            # Gộp thay đổi từ sandbox về thư mục làm việc chính

  # Level 2: Làm việc hàng ngày có cấu trúc
  anvil plan "Thêm đăng nhập OAuth"
  anvil pr               # Tạo PR qua gh với tóm tắt từ Proof Bundle

  # Level 3: Điều phối song song & tối ưu chi phí
  anvil race --engines claude-code,codex,gemini-cli "Tối ưu truy vấn SQL tìm kiếm"
  anvil wave run .kiro/specs/auth-v2/

  # Level 4: Tự động hóa & Agent tự lái
  anvil mcp              # Chạy stdio MCP Server điều khiển anvild
  anvil exec --policy strict.rules --json "Sửa các test đang fail trên CI"
  ```

---

## 7. Lộ trình Triển khai Thực tế theo Milestone & Mở rộng Adapter

Lộ trình chia làm 4 chặng thực dụng, ưu tiên tháo gỡ lỗi và trải nghiệm 30 giây đầu trước khi xây các tính năng điều phối hạng nặng.

### 7.1 Lộ trình Bổ sung Net-New (Đồng bộ trực tiếp với `docs/PLAN.md` & `docs/PROGRESS.md`)

> **Lưu ý đồng bộ với `D:\VIBERCODE\anvil`:** Các hạng mục **M2.1 (`core-broker`: Autonomy, Hook Bus exit-2, Approvals, Rate Limiter)**, **M2.2 (`core-sandbox`: Seatbelt/bwrap/JobObject/WSL)**, và **M2.3 (Live `AcpAdapter`, `CodexAdapter`, `NdjsonAdapter`, `GET /v1/adapters/health`)** **ĐÃ HOÀN TẤT** trong repo. Lộ trình dưới đây chỉ tập trung vào phần **net-new** cần vá gấp hoặc đan xen vào **M2.4 → M3 → M4** của `docs/PLAN.md`.

#### Chặng ƯU TIÊN NGAY (M2.3b — Bảo mật Localhost, Hiệu năng & UX Level 1 trước khi mở rộng M2.4)
- **`crates/daemon`:** **Vá gấp `CorsLayer::permissive()` tại `crates/daemon/src/lib.rs:167`** → strict CORS allowlist + tự sinh loopback bearer-token (`<data_dir>/daemon.token`, `0600`/owner-ACL); thêm bí danh `--port <u16>`; đổi mặc định `--data-dir` sang OS app-data dir; bọc `Store` & `git` bằng `spawn_blocking` / `tokio::process::Command`; nạp `HookBus::load(project_root)` theo dự án; thêm `POST /v1/onboarding/quick-start`, `POST /v1/sessions/{id}/apply` (gộp an toàn + gọi `WorktreeManager::remove` dọn rác worktree), và `GET /v1/preflight`.
- **`crates/core-adapters`:** Nhúng sẵn toàn bộ `adapters/*.adapter.toml` bằng `include_str!` + lớp phủ thư mục cấu hình người dùng; bổ sung runner **`http_sse`** (`src/http_sse.rs`) cho **Atlassian Rovo Dev (`acli rovodev serve`)**; triển khai `probe.rs` (**`PreflightScanner` 2 pha**: Pha 1 `<100–200 ms` 0-subprocess + Pha 2 chạy nền gọi `health::check_all` stream qua SSE) và `context_importer.rs` (đọc chỉ-đọc `AGENTS.md`/`CLAUDE.md`/`GEMINI.md`/`SKILL.md`/MCP configs).
- **`crates/core-worktree`:** Sửa `WorktreeManager::allocate` sang `--detach` để đạt Zero Git Pollution; hỗ trợ thư mục không có `.git` bằng **bản sao/CoW cô lập ngoài cây (`<data_root>/worktrees/<id>`, loại trừ `SHADOW_EXCLUDES`) gắn `ShadowGit`**; bổ sung `apply_to_root` an toàn và nối hoàn chỉnh vòng đời thu hồi `WorktreeManager::remove`.
- **`crates/core-store` & `crates/core-protocol`:** Thêm `PRAGMA user_version` migration + bảng `settings` (lưu `UxMode`, engine mặc định); thêm `AutonomyTier::SmartAuto` (bộ chấm điểm rủi ro tất định `<1 ms` Pure Rust), `PreflightReport`, `UxMode`, `ApplySessionRequest`/`Response`, `ProofBundle`.
- **`crates/cli`:** Tự động phát hiện/khởi chạy nền `anvild` và tự đọc `<data_dir>/daemon.token`; thêm `anvil doctor`, `anvil ask`, `anvil apply`, `anvil rewind`, `anvil tier <1|2|3|4>`, cờ `--json`; cắt `reqwest`/`rustls-tls` thừa khỏi `cli` sang client loopback nhẹ.
- **Root `Cargo.toml`:** Bổ sung `[profile.release]` (`opt-level = "s"`, `lto = "thin"`, `strip = "symbols"`, `panic = "abort"`) và thu hẹp `tokio` features theo từng crate.
- **Mở rộng Adapter P0:** Thêm `gemini-cli.adapter.toml` (`acp_stdio`) và `opencode.adapter.toml` (`acp_stdio`) — tái sử dụng ngay `AcpAdapter` đã có sẵn ở M2.3!

#### Đan xen vào M2.4 (`core-spec`) & M3 (`core-context` + `local-harness`) trong `docs/PLAN.md`
- **Trong M2.4 (`core-spec` + `core-worktree`):** Bổ sung Pre-warmed Worktree Pool (`~500 ms`), `.worktreeinclude` + NTFS Junction/symlink chỉ đọc cho `node_modules` (cấm symlink `target/`/`.venv` khả biến), `PortAllocator`, và **Semantic Conflict Guard** dùng `git merge-tree --write-tree` trong Wave Scheduler; nối streaming `mpsc::Sender<EmittedEvent>` + `CancellationToken` + process pool tái sử dụng phiên (`session/load`) cho `core-adapters`.
- **Trong M3.1 (`core-context`):** Đặt `tree-sitter` grammars sau Cargo feature `repomap-treesitter` (mặc định OFF ở bản phát hành lõi `<15 MB`, dùng pure-Rust outline + lazy LSP fallback; bật khi cần AST PageRank đầy đủ) để giữ đúng ngân sách binary nhẹ.
- **Trong M3.2 (`local-harness` + `core-broker`):** Hoàn thiện `keyring-rs` cho `SecretStore`; bổ sung bảng `profiles` (cô lập `HOME` theo tổ chức/môi trường, nghiêm cấm xoay vòng consumer OAuth), `usage_ledger`, `quota_windows`, `automations`; bổ sung `router.rs` (Architect/Editor + Boomerang + chuyển đổi đa-engine), Cron Automations (`memory.md`), `POST /v1/sessions/race` (Best-of-N), và CLI Level 2–3 (`anvil plan`, `anvil pr`, `anvil race`, `anvil profile`, `anvil usage`).

#### Đan xen vào M4 (`apps/desktop` — Thin UI) & Phase 2–4 trong `docs/PLAN.md`
- **Thin UI Shells theo đúng 4 tầng Progressive Disclosure:** Kế thừa sẵn `daemon.token` + strict CORS; hỗ trợ Embedded Web UI nhẹ (`anvild --ui`, feature `embedded-ui`, 0 phụ thuộc Node cho end-user) song song Tauri v2 (`apps/desktop`, tổng RAM `<100 MB`) và tùy chọn `ratatui` TUI (`feature = "tui"`). Mặc định mở ở **Level 1 (Beginner)**, chỉ hé lộ tính năng Level 2–4 theo *Contextual Upgrade Triggers* hoặc `anvil tier`.
- **Nâng cấp `core-sandbox` & `core-broker`:** Bổ sung động cơ **`execpolicy` thuần TOML** + parser `~100 LOC` tương thích Codex `.rules` (cấm nhúng `starlark-rust`), Windows Restricted Token/AppContainer/MXC, Linux `landlock` + seccomp.
- **Level 4 Control Plane:** `anvil mcp` (stdio MCP server parity 1:1), `anvil exec` (headless CI), phiên dạng cây rẽ nhánh + rolling condenser chạy nền, kết nối lười CDP cho *Click DOM → Prompt*, và A2A Agent Cards.

---

### 7.2 Danh mục Ưu tiên Mở rộng Adapter (`adapters/*.adapter.toml`)

Bên cạnh **7 manifest có sẵn** trong `adapters/` (`kiro`, `antigravity`, `codex`, `claude-code`, `rovo`, `local`, `mock`), Anvil mở rộng theo thứ tự đòn bẩy cao nhất cho người mới và sức phủ hệ sinh thái:

| Độ ưu tiên | File Manifest | Transport ưu tiên | Giá trị chiến lược | Tầng người dùng mục tiêu |
| :---: | :--- | :--- | :--- | :--- |
| **Có sẵn** | `claude-code`, `codex`, `kiro`, `antigravity`, `rovo`, `local`, `mock` | `NativeRpc` / `AcpStdio` / `NdjsonStdio` / `HttpSse` / `BuiltinLocal` / `Mock` | Phủ nhóm engine thương mại hàng đầu + Local LLM (Ollama/LM Studio/vLLM/oMLX) + kiểm thử `0$` tất định. | Level 1 → Level 4 |
| **P0** | `gemini-cli.adapter.toml` | `AcpStdio` (`gemini --acp`) + fallback `NdjsonStdio` (`-p --output-format json`) | **Cửa ngõ miễn phí lớn nhất cho người mới:** Đăng nhập Google miễn phí hạn mức hào phóng, hỗ trợ ACP gốc kèm client-mediated FS sandbox. | **Level 1 (Mặc định lý tưởng cho người mới)** |
| **P0** | `opencode.adapter.toml` | `AcpStdio` (`opencode acp`) / `HttpSse` (`opencode serve`) | **Cầu nối dự phòng 75+ nhà cung cấp:** Một adapter duy nhất mở khóa toàn bộ hệ sinh thái BYOK + cộng đồng mã nguồn mở rất lớn. | Level 1 → Level 3 |
| **P1** | `aider.adapter.toml` | `NdjsonStdio` / CLI headless (`aider --message ... --yes --no-auto-commits`) | **Vua phối hợp Local LLM & Architect/Editor:** Tận dụng khả năng vá code chính xác của Aider ngay trong worktree cô lập của Anvil. | Level 2 → Level 3 |
| **P1** | `goose.adapter.toml` | `NdjsonStdio` (`goose run --recipe ...`) / MCP-native | **Thuần Rust, chuẩn mở AAIF/Linux Foundation:** Nhẹ, tốc độ cao, đồng điệu triết lý Rust + MCP-first của Anvil. | Level 2 → Level 4 |
| **P2** | `crush.adapter.toml` | `NdjsonStdio` (`crush run`) | **Nhị phân Go siêu nhanh:** Không phụ thuộc Node/Python, khởi động dưới 1 giây cho người dùng ưu tiên tốc độ terminal. | Level 2 → Level 3 |
| **P2** | `amp.adapter.toml` | `NdjsonStdio` / thread CLI (`amp t ...`) | Chuyên trị luồng kiểm duyệt kiến trúc nâng cao bằng subagent **Oracle**. | Level 3 → Level 4 |
| **P2** | `pi.adapter.toml` | `NativeRpc` (`pi --mode rpc`) | Dành cho power-user tối giản token (`<1K`-word prompt) và nhóm fan Oh-My-Pi (LSP/DAP/hashlines). | Level 3 → Level 4 |
| **Bonus P3** | `droid.adapter.toml` | `NdjsonStdio` (`droid exec`) | Phục vụ nhóm người dùng Factory Droid muốn hợp nhất luồng phát triển local và CI tự sửa lỗi. | Level 4 / Enterprise |

---

## 8. Kết luận Kiến trúc

Bản thiết kế này nâng cấp Anvil từ nền tảng **M2.3** hiện tại (`8 crates` Rust + `core-broker` + `core-sandbox` + live ACP/Codex/NDJSON adapters) thành một **Multi-Agent Control Plane thế hệ mới** hội tụ đủ 4 phẩm chất hiếm khi cùng tồn tại:
1. **Nhanh – Gọn – Nhẹ ngang công cụ hệ thống** (`<15 MB` daemon, `<25 MB` RAM nhàn rỗi, `<50 ms` khởi động, zero Electron bloat, zero Git pollution).
2. **Mở lên là chạy trong 30 giây** nhờ bộ quét 2 pha (Pha 1 `<200 ms` mở UI tức thì + Pha 2 nền) tự tái sử dụng CLI, gói đăng ký (BYOS), Local LLM, MCP, Skills và Rules sẵn có.
3. **Thân thiện tuyệt đối với người mới** bằng ngôn ngữ tự nhiên, Inbox trực quan, Sandbox mặc định và Rewind 1 chạm.
4. **Đủ chiều sâu cho kỹ sư kỳ cựu & doanh nghiệp** thông qua 4 tầng Progressive Disclosure dẫn thẳng tới Best-of-N Race, Parallel Wave DAG, Multi-Profile Quota Router, OS Micro-Sandbox và `anvil mcp`.
