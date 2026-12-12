//! The tools the local model can call. Every call is authorized by the broker (autonomy tier,
//! hooks, approvals) and every path goes through the sandbox policy before it is touched.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use anvil_broker::{Broker, ToolCategory, ToolRequest, Verdict};
use anvil_context::{TrimOptions, trim_output};
use anvil_protocol::AutonomyTier;
use anvil_sandbox::{SandboxPolicy, SandboxedCommand};
use regex::Regex;
use serde_json::{Value, json};

use crate::hashline::{Edit, annotate, apply_edits_detailed, show_regions};
use crate::wire::ToolSpec;

const MAX_READ_LINES: usize = 2000;
const MAX_SEARCH_MATCHES: usize = 100;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;

pub fn specs() -> Vec<ToolSpec> {
    let spec = |name: &str, description: &str, parameters: Value| ToolSpec {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        spec(
            "read_file",
            "Read a file. Each line is shown as `<line>#<hash>| <code>`; use those anchors with hashline_edit.",
            json!({"type":"object","required":["path"],"properties":{
                "path":{"type":"string"},
                "start_line":{"type":"integer","minimum":1},
                "end_line":{"type":"integer","minimum":1}}}),
        ),
        spec(
            "hashline_edit",
            "Replace line ranges in an existing file. Each edit gives start_anchor and end_anchor (like `12#QZ`, copied from read_file) and new_content, the replacement text without anchors (empty deletes the lines). All edits apply or none. To insert, repeat a neighbouring line in new_content. Keep the indentation of the code in new_content; if it has none at all, the indentation of the replaced lines is added.",
            json!({"type":"object","required":["path","edits"],"properties":{
                "path":{"type":"string"},
                "edits":{"type":"array","items":{"type":"object",
                    "required":["start_anchor","end_anchor","new_content"],
                    "properties":{"start_anchor":{"type":"string"},"end_anchor":{"type":"string"},"new_content":{"type":"string"}}}}}}),
        ),
        spec(
            "write_file",
            "Create a file or overwrite it completely. Prefer hashline_edit for existing files.",
            json!({"type":"object","required":["path","content"],"properties":{
                "path":{"type":"string"},"content":{"type":"string"}}}),
        ),
        spec(
            "search_files",
            "Search file contents with a regular expression. Returns `path:line: text`.",
            json!({"type":"object","required":["pattern"],"properties":{
                "pattern":{"type":"string"},
                "path":{"type":"string","description":"directory or file, default: project root"}}}),
        ),
        spec(
            "run_command",
            "Run a shell command in the project root and return its output.",
            json!({"type":"object","required":["command"],"properties":{"command":{"type":"string"}}}),
        ),
        spec(
            "finish_task",
            "Call when the task is done (or cannot be done), with a short summary for the user.",
            json!({"type":"object","required":["summary"],"properties":{"summary":{"type":"string"}}}),
        ),
    ]
}

#[derive(Debug, Clone)]
pub struct ToolResult {
    pub ok: bool,
    /// Text returned to the model, hook context appended.
    pub content: String,
    /// Set by `finish_task`.
    pub finished: Option<String>,
}

impl ToolResult {
    fn ok(content: impl Into<String>) -> Self {
        Self {
            ok: true,
            content: content.into(),
            finished: None,
        }
    }

    fn err(content: impl Into<String>) -> Self {
        Self {
            ok: false,
            content: content.into(),
            finished: None,
        }
    }
}

pub struct ToolEnv {
    pub broker: Arc<Broker>,
    pub policy: SandboxPolicy,
    pub session_id: String,
    pub tier: AutonomyTier,
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolResult> {
    args[key]
        .as_str()
        .ok_or_else(|| ToolResult::err(format!("missing or non-string argument '{key}'")))
}

impl ToolEnv {
    pub async fn execute(&self, name: &str, args: &Value) -> ToolResult {
        let mut result = match self.dispatch(name, args).await {
            Ok(r) | Err(r) => r,
        };
        result.content = result.content.trim_end().to_string();
        result
    }

    async fn dispatch(&self, name: &str, args: &Value) -> Result<ToolResult, ToolResult> {
        match name {
            "read_file" => {
                let path = str_arg(args, "path")?;
                let hooks = self.authorize(name, ToolCategory::FsRead, path).await?;
                let file = self
                    .policy
                    .check_read(Path::new(path))
                    .map_err(|e| ToolResult::err(e.to_string()))?;
                let text = std::fs::read_to_string(&file)
                    .map_err(|e| ToolResult::err(format!("cannot read {path}: {e}")))?;
                let start = args["start_line"].as_u64().unwrap_or(1) as usize;
                let total = text.lines().count();
                let end = args["end_line"]
                    .as_u64()
                    .map_or(total, |e| e as usize)
                    .min(start.saturating_sub(1) + MAX_READ_LINES);
                let mut out = annotate(&text, start, Some(end));
                if end < total {
                    let _ = write!(
                        out,
                        "[showing lines {start}-{end} of {total}; pass start_line/end_line for more]"
                    );
                }
                Ok(with_hooks(ToolResult::ok(out), hooks))
            }
            "write_file" => {
                let (path, content) = (str_arg(args, "path")?, str_arg(args, "content")?);
                let hooks = self.authorize(name, ToolCategory::FsWrite, path).await?;
                let file = self
                    .policy
                    .check_write(Path::new(path))
                    .map_err(|e| ToolResult::err(e.to_string()))?;
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| ToolResult::err(e.to_string()))?;
                }
                std::fs::write(&file, content)
                    .map_err(|e| ToolResult::err(format!("cannot write {path}: {e}")))?;
                Ok(with_hooks(
                    ToolResult::ok(format!("Wrote {path} ({} bytes).", content.len())),
                    hooks,
                ))
            }
            "hashline_edit" => {
                let path = str_arg(args, "path")?;
                let edits: Vec<Edit> = serde_json::from_value(args["edits"].clone())
                    .map_err(|e| ToolResult::err(format!("bad 'edits': {e}")))?;
                if edits.is_empty() {
                    return Err(ToolResult::err("'edits' is empty"));
                }
                let hooks = self.authorize(name, ToolCategory::FsWrite, path).await?;
                let file = self
                    .policy
                    .check_write(Path::new(path))
                    .map_err(|e| ToolResult::err(e.to_string()))?;
                let text = std::fs::read_to_string(&file).map_err(|e| {
                    ToolResult::err(format!(
                        "cannot read {path}: {e} (use write_file to create new files)"
                    ))
                })?;
                let applied = apply_edits_detailed(&text, &edits)
                    .map_err(|e| ToolResult::err(e.to_string()))?;
                std::fs::write(&file, &applied.text)
                    .map_err(|e| ToolResult::err(format!("cannot write {path}: {e}")))?;
                // Show what the edit produced, with fresh anchors: a range that swallowed a
                // neighbouring line (a dropped `def`, a lost brace) is visible immediately.
                let shown = show_regions(&applied.text, &applied.regions, 2, 40);
                Ok(with_hooks(
                    ToolResult::ok(format!(
                        "Applied {} edit(s) to {path}. The edited region now reads (check that nothing next to it was lost; these anchors are current):\n{}{}",
                        edits.len(),
                        shown,
                        applied
                            .notes
                            .iter()
                            .map(|n| format!("\nNote: {n}"))
                            .collect::<String>()
                    )),
                    hooks,
                ))
            }
            "search_files" => {
                let pattern = str_arg(args, "pattern")?;
                let dir = args["path"].as_str().unwrap_or(".");
                let hooks = self.authorize(name, ToolCategory::FsRead, pattern).await?;
                let re = Regex::new(pattern)
                    .map_err(|e| ToolResult::err(format!("invalid regex: {e}")))?;
                let root = self
                    .policy
                    .check_read(Path::new(dir))
                    .map_err(|e| ToolResult::err(e.to_string()))?;
                Ok(with_hooks(ToolResult::ok(self.search(&re, &root)), hooks))
            }
            "run_command" => {
                let command = str_arg(args, "command")?;
                let hooks = self
                    .authorize(name, classify_command(command), command)
                    .await?;
                Ok(with_hooks(self.run_command(command).await, hooks))
            }
            "finish_task" => {
                let summary = args["summary"].as_str().unwrap_or("").to_string();
                Ok(ToolResult {
                    ok: true,
                    content: "Task finished.".into(),
                    finished: Some(summary),
                })
            }
            other => Err(ToolResult::err(format!(
                "unknown tool '{other}'. Available: read_file, hashline_edit, write_file, search_files, run_command, finish_task"
            ))),
        }
    }

    /// Hook context comes back to the model; a denial is reported as a normal tool result so
    /// the model can pick another approach.
    async fn authorize(
        &self,
        tool: &str,
        category: ToolCategory,
        subject: &str,
    ) -> Result<Vec<String>, ToolResult> {
        let req = ToolRequest {
            session_id: self.session_id.clone(),
            tier: self.tier,
            tool_name: tool.to_string(),
            category,
            subject: subject.to_string(),
            cwd: self.policy.worktree_root.clone(),
            hook_depth: 0,
        };
        match self.broker.authorize(&req).await {
            Ok(Verdict::Allowed { context }) => Ok(context),
            Ok(Verdict::Denied { reason }) => Err(ToolResult::err(format!(
                "Denied: {reason}. Do not retry this action; choose another approach or call finish_task."
            ))),
            Err(e) => Err(ToolResult::err(format!("authorization failed: {e}"))),
        }
    }

    fn search(&self, re: &Regex, root: &Path) -> String {
        let base = &self.policy.worktree_root;
        let mut walker = ignore::WalkBuilder::new(root);
        walker.require_git(false).sort_by_file_path(|a, b| a.cmp(b));
        let mut out = String::new();
        let mut found = 0;
        'walk: for entry in walker.build().flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file())
                || entry
                    .metadata()
                    .map(|m| m.len() > MAX_SEARCH_FILE_BYTES)
                    .unwrap_or(true)
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let rel = entry.path().strip_prefix(base).unwrap_or(entry.path());
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    let shown: String = line.trim().chars().take(200).collect();
                    let _ = writeln!(out, "{}:{}: {shown}", rel.display(), i + 1);
                    found += 1;
                    if found >= MAX_SEARCH_MATCHES {
                        let _ = writeln!(
                            out,
                            "[stopped after {MAX_SEARCH_MATCHES} matches; narrow the pattern or path]"
                        );
                        break 'walk;
                    }
                }
            }
        }
        if found == 0 {
            "No matches.".into()
        } else {
            out
        }
    }

    async fn run_command(&self, command: &str) -> ToolResult {
        let mut policy = self.policy.clone();
        policy.allow_network = self.tier == AutonomyTier::High;
        #[cfg(windows)]
        let cmd = SandboxedCommand::new("cmd", policy).args(["/C", command]);
        #[cfg(not(windows))]
        let cmd = SandboxedCommand::new("sh", policy).args(["-c", command]);
        match cmd.run().await {
            Err(e) => ToolResult::err(format!("could not run the command: {e}")),
            Ok(o) if o.timed_out => ToolResult::err("The command timed out and was killed."),
            Ok(o) => {
                let mut text = o.stdout;
                if !o.stderr.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&o.stderr);
                }
                let trimmed = trim_output(&text, &TrimOptions::default());
                let code = o
                    .code
                    .map_or("killed by signal".to_string(), |c| format!("exit code {c}"));
                ToolResult {
                    ok: o.code == Some(0),
                    content: format!("{}\n[{code}]", trimmed.text),
                    finished: None,
                }
            }
        }
    }
}

fn with_hooks(mut r: ToolResult, hook_context: Vec<String>) -> ToolResult {
    for c in hook_context.into_iter().filter(|c| !c.trim().is_empty()) {
        r.content.push_str("\n[hook] ");
        r.content.push_str(c.trim());
    }
    r
}

/// How risky a shell command is, for the autonomy matrix. Anything with shell operators or an
/// unknown program counts as a build (needs more trust than a plain read).
pub fn classify_command(command: &str) -> ToolCategory {
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some(&first) = words.first() else {
        return ToolCategory::ShellBuild;
    };
    if words.windows(2).any(|w| w[0] == "git" && w[1] == "push") {
        return ToolCategory::GitPush;
    }
    const NETWORK: &[&str] = &[
        "curl", "wget", "ssh", "scp", "sftp", "nc", "ncat", "ping", "ftp", "telnet",
    ];
    if words.iter().any(|w| NETWORK.contains(w)) {
        return ToolCategory::Network;
    }
    if command.contains(['\n', ';', '|', '&', '>', '<', '`', '$']) {
        return ToolCategory::ShellBuild;
    }
    const SAFE: &[&str] = &[
        "ls", "cat", "pwd", "echo", "head", "tail", "wc", "grep", "rg", "which", "tree", "stat",
        "file", "date", "whoami",
    ];
    const SAFE_GIT: &[&str] = &[
        "status",
        "diff",
        "log",
        "show",
        "rev-parse",
        "branch",
        "ls-files",
        "blame",
    ];
    let safe = match first {
        "git" => words.get(1).is_some_and(|s| SAFE_GIT.contains(s)),
        "find" => !words
            .iter()
            .any(|w| matches!(*w, "-exec" | "-delete" | "-execdir" | "-ok")),
        f => SAFE.contains(&f),
    };
    if safe {
        ToolCategory::ShellSafe
    } else {
        ToolCategory::ShellBuild
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_classified_conservatively() {
        use ToolCategory::*;
        for (cmd, want) in [
            ("ls -la src", ShellSafe),
            ("git status --short", ShellSafe),
            ("git diff HEAD~1", ShellSafe),
            ("find . -name '*.rs'", ShellSafe),
            ("find . -name x -delete", ShellBuild),
            ("cargo test", ShellBuild),
            ("git commit -m x", ShellBuild),
            ("ls && rm -rf x", ShellBuild),
            ("cat a > b", ShellBuild),
            ("echo $(whoami)", ShellBuild),
            ("git push origin main", GitPush),
            ("curl https://example.com", Network),
            ("", ShellBuild),
        ] {
            assert_eq!(classify_command(cmd), want, "{cmd}");
        }
    }

    #[test]
    fn tool_specs_cover_the_plan_and_have_object_schemas() {
        let names: Vec<_> = specs().into_iter().map(|s| s.name).collect();
        for n in [
            "read_file",
            "hashline_edit",
            "write_file",
            "search_files",
            "run_command",
            "finish_task",
        ] {
            assert!(names.contains(&n.to_string()), "{n}");
        }
        assert!(specs().iter().all(|s| s.parameters["type"] == "object"));
    }
}
