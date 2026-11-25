//! Native Codex-style local Markdown memory subsystem behind an extensible `MemoryStore` trait.
//!
//! Architectural design inspired by OpenAI Codex (`codex-rs/memories/` and `codex-rs/ext/memories/`,
//! commit `ebd0765`):
//! - Bounded `memory_summary.md` (< 10,000 UTF-8 bytes) injected at session start.
//! - Compact per-session `rollout_summaries/<slug>.md` + `raw_memories.md`.
//! - Explicit user/agent notes under `extensions/ad_hoc/notes/`.
//! - Usage tracking (`usage_count`, `last_usage`) and expiry pruning (`max_unused_days`).
//! - Git-baseline diff detection (`phase2_workspace_diff.md`): zero AI consolidation cost when clean.
//!
//! Because all runtime interactions go through `MemoryStore`, an optional MCP/CAJAL or hybrid
//! backend can be plugged in later without changing callers.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use orchestra_events::AgentKind;
use orchestra_executor::background_command;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

/// Hard size budget for `memory_summary.md` (matching Codex's `consolidation_v2.md` limit).
pub const MAX_MEMORY_SUMMARY_BYTES: usize = 10_000;
const RAW_MEMORIES_FILENAME: &str = "raw_memories.md";
const MEMORY_SUMMARY_FILENAME: &str = "memory_summary.md";
const PHASE2_DIFF_FILENAME: &str = "phase2_workspace_diff.md";
const INDEX_FILENAME: &str = "index.json";
const ROLLOUT_SUMMARIES_DIR: &str = "rollout_summaries";
const AD_HOC_NOTES_DIR: &str = "extensions/ad_hoc/notes";
const DISABLED_HOOKS_PATH: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("memory summary exceeds {max} UTF-8 bytes (got {actual})")]
    SummaryTooLarge { actual: usize, max: usize },

    #[error("invalid memory path or slug '{0}'")]
    InvalidPath(String),

    #[error("empty search query")]
    EmptyQuery,

    #[error("git baseline error: {0}")]
    Git(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Retention and ranking rules matching Codex's two-phase memory pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// Maximum number of top-ranked rollout summaries kept active for consolidation.
    pub max_selected_summaries: usize,
    /// Unused summaries older than this many days are pruned during Phase 2.
    pub max_unused_days: i64,
    /// Hard UTF-8 byte ceiling for `memory_summary.md`.
    pub max_summary_bytes: usize,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            max_selected_summaries: 64,
            max_unused_days: 30,
            max_summary_bytes: MAX_MEMORY_SUMMARY_BYTES,
        }
    }
}

/// Kind of explicit ad-hoc memory note requested by the user or orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdHocNoteKind {
    Remember,
    Correct,
    Forget,
}

/// Input submitted at the end of a session/task (Phase 1 extraction input).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMemoryInput {
    pub session_id: String,
    pub project_scope: String,
    pub agent: AgentKind,
    pub slug_hint: Option<String>,
    pub summary: String,
    pub raw_memory: String,
    #[serde(default)]
    pub key_files: Vec<String>,
}

/// Metadata tracked per rollout summary in `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloutSummaryMeta {
    pub slug: String,
    pub session_id: String,
    pub project_scope: String,
    pub agent: AgentKind,
    pub relative_path: String,
    pub generated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_usage: Option<DateTime<Utc>>,
    #[serde(default)]
    pub usage_count: u64,
    pub one_line_hint: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MemoryIndex {
    entries: HashMap<String, RolloutSummaryMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_consolidated_at: Option<DateTime<Utc>>,
}

/// Single line match returned by `MemoryStore::search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySearchMatch {
    pub path: String,
    pub line_number: usize,
    pub snippet: String,
}

/// Paginated search response over local Markdown memory artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySearchResponse {
    pub query: String,
    pub matches: Vec<MemorySearchMatch>,
    pub next_cursor: Option<usize>,
    pub truncated: bool,
}

/// Result of preparing Phase 2 global consolidation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsolidationPlan {
    /// Git workspace baseline has no changes -> zero LLM cost.
    UpToDate,
    /// Workspace changed -> consolidation needed using `diff_markdown` and `prompt`.
    NeedsConsolidation {
        diff_path: PathBuf,
        diff_markdown: String,
        prompt: String,
        pruned_count: usize,
    },
}

/// Provider-agnostic memory backend trait.
///
/// `MarkdownMemoryStore` is the default native Codex-style implementation.
/// Future hybrid or MCP/CAJAL stores implement this exact trait.
pub trait MemoryStore: Send + Sync {
    fn load_summary(&self) -> Result<Option<String>, MemoryError>;
    fn list_summaries(&self) -> Result<Vec<RolloutSummaryMeta>, MemoryError>;
    fn read_summary(&self, slug: &str) -> Result<Option<String>, MemoryError>;
    fn search(
        &self,
        query: &str,
        max_results: usize,
        cursor: usize,
    ) -> Result<MemorySearchResponse, MemoryError>;
    fn record_usage(&mut self, slug: &str) -> Result<bool, MemoryError>;
    fn add_ad_hoc_note(&mut self, kind: AdHocNoteKind, content: &str)
    -> Result<PathBuf, MemoryError>;
    fn record_session_memory(
        &mut self,
        input: SessionMemoryInput,
    ) -> Result<RolloutSummaryMeta, MemoryError>;
    fn prepare_consolidation(&mut self) -> Result<ConsolidationPlan, MemoryError>;
    fn commit_consolidation(&mut self, summary_markdown: &str) -> Result<(), MemoryError>;
    fn consolidate_deterministically(&mut self) -> Result<bool, MemoryError>;
}

/// Native Codex-style Markdown + Git-baseline memory store.
#[derive(Debug)]
pub struct MarkdownMemoryStore {
    root: PathBuf,
    config: MemoryConfig,
    index: MemoryIndex,
}

impl MarkdownMemoryStore {
    pub fn open(root: PathBuf, config: MemoryConfig) -> Result<Self, MemoryError> {
        fs::create_dir_all(root.join(ROLLOUT_SUMMARIES_DIR))?;
        fs::create_dir_all(root.join(AD_HOC_NOTES_DIR))?;

        let index_path = root.join(INDEX_FILENAME);
        let index = if index_path.exists() {
            let raw = fs::read_to_string(&index_path)?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            MemoryIndex::default()
        };

        let store = Self {
            root,
            config,
            index,
        };
        store.ensure_git_baseline()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn save_index(&self) -> Result<(), MemoryError> {
        let json = serde_json::to_string_pretty(&self.index)?;
        fs::write(self.root.join(INDEX_FILENAME), json)?;
        Ok(())
    }

    fn ensure_git_baseline(&self) -> Result<(), MemoryError> {
        if !self.root.join(".git").exists() {
            git_in(&self.root, ["init"])?;
            git_in(&self.root, ["config", "user.email", "orchestra-memory@local"])?;
            git_in(&self.root, ["config", "user.name", "Orchestra Memory"])?;
            if !self.root.join(RAW_MEMORIES_FILENAME).exists() {
                fs::write(
                    self.root.join(RAW_MEMORIES_FILENAME),
                    "# Raw Memories\n\n(empty)\n",
                )?;
            }
            self.reset_git_baseline("initial memory baseline")?;
        }
        Ok(())
    }

    fn reset_git_baseline(&self, message: &str) -> Result<(), MemoryError> {
        let diff_file = self.root.join(PHASE2_DIFF_FILENAME);
        if diff_file.exists() {
            let _ = fs::remove_file(&diff_file);
        }
        git_in(&self.root, ["add", "-A"])?;
        let status = git_in(&self.root, ["status", "--porcelain"])?;
        if !status.trim().is_empty() {
            git_in(&self.root, ["commit", "-m", message])?;
        }
        Ok(())
    }

    fn rebuild_raw_memories(&self) -> Result<(), MemoryError> {
        let mut sorted: Vec<&RolloutSummaryMeta> = self.index.entries.values().collect();
        // Stable ascending session_id order (matching Codex's anti-churn ordering).
        sorted.sort_by(|a, b| a.session_id.cmp(&b.session_id));

        let mut buf = String::from("# Raw Memories\n\n");
        if sorted.is_empty() {
            buf.push_str("(no memories recorded)\n");
        } else {
            for meta in sorted {
                let full_path = self.root.join(&meta.relative_path);
                if let Ok(content) = fs::read_to_string(&full_path) {
                    buf.push_str(&format!(
                        "## {} ({} | {})\n\n{}\n\n",
                        meta.slug, meta.project_scope, meta.agent, content.trim()
                    ));
                }
            }
        }
        fs::write(self.root.join(RAW_MEMORIES_FILENAME), buf)?;
        Ok(())
    }

    fn compute_workspace_diff(&self) -> Result<String, MemoryError> {
        let status = git_in(&self.root, ["status", "--porcelain"])?;
        if status.trim().is_empty() {
            return Ok(String::new());
        }
        // Stage untracked files with intent-to-add (`git add -N`) or read diff directly.
        let tracked_diff = git_in(&self.root, ["diff", "HEAD"]).unwrap_or_default();
        let mut combined = String::from("# Memory Workspace Diff\n\n## Status\n```text\n");
        combined.push_str(status.trim());
        combined.push_str("\n```\n");
        if !tracked_diff.trim().is_empty() {
            combined.push_str("\n## Tracked Diff\n```diff\n");
            combined.push_str(tracked_diff.trim());
            combined.push_str("\n```\n");
        }
        Ok(combined)
    }

    fn render_consolidation_prompt(&self, diff_path: &Path) -> String {
        format!(
            "Consolidate the supplied rollout summaries under `{}` into `memory_summary.md`.\n\
             Read `{}` first, then inspect `rollout_summaries/` and `extensions/ad_hoc/notes/` as needed.\n\
             Rules:\n\
             - Keep the entire `memory_summary.md` strictly under {} UTF-8 bytes.\n\
             - Begin with `v1`, followed by `## User Profile`, `## User preferences`, `## General Tips`, and `## What's in Memory`.\n\
             - Ground every claim in evidence; later corrections supersede earlier claims; remove deleted sources.\n\
             - Never include secrets or OAuth tokens.",
            self.root.display(),
            diff_path.display(),
            self.config.max_summary_bytes
        )
    }

    fn collect_ad_hoc_notes(&self) -> Vec<String> {
        let dir = self.root.join(AD_HOC_NOTES_DIR);
        let Ok(read_dir) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .filter_map(|p| fs::read_to_string(p).ok())
            .collect()
    }
}

impl MemoryStore for MarkdownMemoryStore {
    fn load_summary(&self) -> Result<Option<String>, MemoryError> {
        let path = self.root.join(MEMORY_SUMMARY_FILENAME);
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(fs::read_to_string(path)?))
    }

    fn list_summaries(&self) -> Result<Vec<RolloutSummaryMeta>, MemoryError> {
        let mut list: Vec<RolloutSummaryMeta> = self.index.entries.values().cloned().collect();
        // Rank by usage_count DESC, then most recent activity DESC (matching Codex).
        list.sort_by(|a, b| {
            let a_time = a.last_usage.unwrap_or(a.generated_at);
            let b_time = b.last_usage.unwrap_or(b.generated_at);
            b.usage_count
                .cmp(&a.usage_count)
                .then_with(|| b_time.cmp(&a_time))
                .then_with(|| a.slug.cmp(&b.slug))
        });
        Ok(list)
    }

    fn read_summary(&self, slug: &str) -> Result<Option<String>, MemoryError> {
        if slug.contains("..") || slug.contains('/') || slug.contains('\\') {
            return Err(MemoryError::InvalidPath(slug.to_string()));
        }
        let path = self
            .root
            .join(ROLLOUT_SUMMARIES_DIR)
            .join(format!("{slug}.md"));
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(fs::read_to_string(path)?))
    }

    fn search(
        &self,
        query: &str,
        max_results: usize,
        cursor: usize,
    ) -> Result<MemorySearchResponse, MemoryError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(MemoryError::EmptyQuery);
        }
        let needle = trimmed.to_ascii_lowercase();
        let mut matches = Vec::new();

        let search_dirs = [
            self.root.join(ROLLOUT_SUMMARIES_DIR),
            self.root.join(AD_HOC_NOTES_DIR),
        ];
        for dir in search_dirs {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = read_dir
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| p.is_file())
                .collect();
            files.sort();

            for file in files {
                let Ok(content) = fs::read_to_string(&file) else {
                    continue;
                };
                let rel = file
                    .strip_prefix(&self.root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                for (idx, line) in content.lines().enumerate() {
                    if line.to_ascii_lowercase().contains(&needle) {
                        matches.push(MemorySearchMatch {
                            path: rel.clone(),
                            line_number: idx + 1,
                            snippet: line.trim().to_string(),
                        });
                    }
                }
            }
        }

        let start = cursor.min(matches.len());
        let end = start.saturating_add(max_results.max(1)).min(matches.len());
        let truncated = end < matches.len();
        let next_cursor = truncated.then_some(end);

        Ok(MemorySearchResponse {
            query: trimmed.to_string(),
            matches: matches[start..end].to_vec(),
            next_cursor,
            truncated,
        })
    }

    fn record_usage(&mut self, slug: &str) -> Result<bool, MemoryError> {
        let Some(entry) = self.index.entries.get_mut(slug) else {
            return Ok(false);
        };
        entry.usage_count += 1;
        entry.last_usage = Some(Utc::now());
        self.save_index()?;
        Ok(true)
    }

    fn add_ad_hoc_note(
        &mut self,
        kind: AdHocNoteKind,
        content: &str,
    ) -> Result<PathBuf, MemoryError> {
        let ts = Utc::now().format("%Y-%m-%dT%H-%M-%S");
        let short_id = &Uuid::new_v4().simple().to_string()[..6];
        let label = match kind {
            AdHocNoteKind::Remember => "remember",
            AdHocNoteKind::Correct => "correct",
            AdHocNoteKind::Forget => "forget",
        };
        let filename = format!("{ts}-{label}-{short_id}.md");
        let path = self.root.join(AD_HOC_NOTES_DIR).join(filename);
        let sanitized = redact_secrets(content);
        let body = format!(
            "# Ad-Hoc Note ({label})\n- timestamp: {}\n\n{}\n",
            Utc::now().to_rfc3339(),
            sanitized.trim()
        );
        fs::write(&path, body)?;
        Ok(path)
    }

    fn record_session_memory(
        &mut self,
        input: SessionMemoryInput,
    ) -> Result<RolloutSummaryMeta, MemoryError> {
        let now = Utc::now();
        let base_slug = input
            .slug_hint
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&input.session_id);
        let slug = sanitize_slug(base_slug);
        let relative_path = format!("{ROLLOUT_SUMMARIES_DIR}/{slug}.md");

        let clean_summary = redact_secrets(&input.summary);
        let clean_raw = redact_secrets(&input.raw_memory);
        let one_line_hint = clean_summary
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("Session summary")
            .trim()
            .chars()
            .take(140)
            .collect::<String>();

        let mut doc = format!(
            "# Session Summary: {slug}\n\
             - session_id: {}\n\
             - project: {}\n\
             - agent: {}\n\
             - recorded_at: {}\n",
            input.session_id,
            input.project_scope,
            input.agent,
            now.to_rfc3339()
        );
        if !input.key_files.is_empty() {
            doc.push_str(&format!("- key_files: {}\n", input.key_files.join(", ")));
        }
        doc.push_str("\n## Summary\n");
        doc.push_str(clean_summary.trim());
        doc.push_str("\n\n## Details\n");
        doc.push_str(clean_raw.trim());
        doc.push('\n');

        fs::write(self.root.join(&relative_path), doc)?;

        let existing = self.index.entries.get(&slug);
        let meta = RolloutSummaryMeta {
            slug: slug.clone(),
            session_id: input.session_id,
            project_scope: input.project_scope,
            agent: input.agent,
            relative_path,
            generated_at: now,
            last_usage: existing.and_then(|e| e.last_usage),
            usage_count: existing.map(|e| e.usage_count).unwrap_or(0),
            one_line_hint,
        };
        self.index.entries.insert(slug, meta.clone());
        self.save_index()?;
        self.rebuild_raw_memories()?;
        Ok(meta)
    }

    fn prepare_consolidation(&mut self) -> Result<ConsolidationPlan, MemoryError> {
        let cutoff = Utc::now() - ChronoDuration::days(self.config.max_unused_days.max(1));
        let mut ranked = self.list_summaries()?;
        let mut pruned_slugs = Vec::new();

        // Filter out expired entries and cap at `max_selected_summaries`.
        let mut kept = Vec::new();
        for meta in ranked.drain(..) {
            let activity = meta.last_usage.unwrap_or(meta.generated_at);
            if activity < cutoff || kept.len() >= self.config.max_selected_summaries {
                pruned_slugs.push(meta.slug);
            } else {
                kept.push(meta);
            }
        }

        let pruned_count = pruned_slugs.len();
        if pruned_count > 0 {
            for slug in &pruned_slugs {
                if let Some(removed) = self.index.entries.remove(slug) {
                    let _ = fs::remove_file(self.root.join(&removed.relative_path));
                }
            }
            self.save_index()?;
            self.rebuild_raw_memories()?;
        }

        let diff_markdown = self.compute_workspace_diff()?;
        if diff_markdown.trim().is_empty() {
            return Ok(ConsolidationPlan::UpToDate);
        }

        let diff_path = self.root.join(PHASE2_DIFF_FILENAME);
        fs::write(&diff_path, &diff_markdown)?;
        let prompt = self.render_consolidation_prompt(&diff_path);

        Ok(ConsolidationPlan::NeedsConsolidation {
            diff_path,
            diff_markdown,
            prompt,
            pruned_count,
        })
    }

    fn commit_consolidation(&mut self, summary_markdown: &str) -> Result<(), MemoryError> {
        let sanitized = redact_secrets(summary_markdown);
        if sanitized.len() > self.config.max_summary_bytes {
            return Err(MemoryError::SummaryTooLarge {
                actual: sanitized.len(),
                max: self.config.max_summary_bytes,
            });
        }
        fs::write(self.root.join(MEMORY_SUMMARY_FILENAME), sanitized)?;
        self.index.last_consolidated_at = Some(Utc::now());
        self.save_index()?;
        self.reset_git_baseline("consolidate memory summary")?;
        Ok(())
    }

    fn consolidate_deterministically(&mut self) -> Result<bool, MemoryError> {
        match self.prepare_consolidation()? {
            ConsolidationPlan::UpToDate => Ok(false),
            ConsolidationPlan::NeedsConsolidation { .. } => {
                let summaries = self.list_summaries()?;
                let notes = self.collect_ad_hoc_notes();

                let mut out = String::from(
                    "v1\n\n## User Profile\nLocal Orchestra workspace user.\n\n## User preferences\n",
                );
                if notes.is_empty() {
                    out.push_str("- No explicit ad-hoc preference notes recorded yet.\n");
                } else {
                    for note in notes.iter().take(12) {
                        if let Some(first_body) = note
                            .lines()
                            .skip_while(|l| l.starts_with('#') || l.starts_with('-') || l.trim().is_empty())
                            .find(|l| !l.trim().is_empty())
                        {
                            out.push_str(&format!("- {}\n", first_body.trim()));
                        }
                    }
                }

                out.push_str("\n## General Tips\n- Read matching files under `rollout_summaries/` only when deeper evidence is needed.\n\n## What's in Memory\n");
                for meta in &summaries {
                    let line = format!(
                        "- {} — {} (project={}, agent={}, uses={})\n",
                        meta.relative_path,
                        meta.one_line_hint,
                        meta.project_scope,
                        meta.agent,
                        meta.usage_count
                    );
                    if out.len() + line.len() + 64 >= self.config.max_summary_bytes {
                        break;
                    }
                    out.push_str(&line);
                }

                self.commit_consolidation(&out)?;
                Ok(true)
            }
        }
    }
}

/// Redact common secret patterns before persisting any memory text to disk.
pub fn redact_secrets(text: &str) -> String {
    let mut lines_out = Vec::new();
    let mut in_private_key = false;

    for line in text.lines() {
        if line.contains("BEGIN PRIVATE KEY") || line.contains("BEGIN RSA PRIVATE KEY") {
            in_private_key = true;
            lines_out.push("[REDACTED_PRIVATE_KEY]".to_string());
            continue;
        }
        if in_private_key {
            if line.contains("END PRIVATE KEY") || line.contains("END RSA PRIVATE KEY") {
                in_private_key = false;
            }
            continue;
        }

        let mut cleaned_tokens = Vec::new();
        for token in line.split_whitespace() {
            let trimmed = token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
            if trimmed.starts_with("sk-")
                || trimmed.starts_with("ghp_")
                || trimmed.starts_with("AIza")
                || trimmed.starts_with("AKIA")
                || trimmed.starts_with("xoxb-")
            {
                cleaned_tokens.push("[REDACTED_SECRET]");
            } else {
                cleaned_tokens.push(token);
            }
        }
        lines_out.push(cleaned_tokens.join(" "));
    }

    lines_out.join("\n")
}

fn sanitize_slug(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    if cleaned.is_empty() {
        format!("mem-{}", &Uuid::new_v4().simple().to_string()[..8])
    } else {
        cleaned
    }
}

fn git_in<I, S>(cwd: &Path, args: I) -> Result<String, MemoryError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let output = background_command("git")
        .current_dir(cwd)
        .args(["-c", &format!("core.hooksPath={DISABLED_HOOKS_PATH}")])
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(MemoryError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn redacts_secrets_and_runs_two_phase_git_diff_consolidation() {
        let dir = tempdir().unwrap();
        let mut store =
            MarkdownMemoryStore::open(dir.path().to_path_buf(), MemoryConfig::default()).unwrap();

        // Initially clean -> UpToDate (0 tokens!).
        assert_eq!(
            store.prepare_consolidation().unwrap(),
            ConsolidationPlan::UpToDate
        );

        // Phase 1: record session memory containing an accidental secret token.
        let meta = store
            .record_session_memory(SessionMemoryInput {
                session_id: "sess-1".to_string(),
                project_scope: "orchestra".to_string(),
                agent: AgentKind::Codex,
                slug_hint: Some("windows-stdin-fix".to_string()),
                summary: "Fixed Windows .cmd multiline prompt via stdin (never leak sk-secret12345)"
                    .to_string(),
                raw_memory: "Observed CVE-2024-24576 invalid batch args on Windows.".to_string(),
                key_files: vec!["crates/agent-codex/src/lib.rs".to_string()],
            })
            .unwrap();

        let saved = store.read_summary(&meta.slug).unwrap().unwrap();
        assert!(!saved.contains("sk-secret12345"));
        assert!(saved.contains("[REDACTED_SECRET]"));

        // Add ad-hoc preference note and record usage.
        store
            .add_ad_hoc_note(AdHocNoteKind::Remember, "Always keep Vault/ updated in Spanish")
            .unwrap();
        assert!(store.record_usage(&meta.slug).unwrap());

        // Search finds the rollout summary.
        let hits = store.search("stdin", 10, 0).unwrap();
        assert!(!hits.matches.is_empty());

        // Phase 2: workspace is now dirty -> NeedsConsolidation.
        let plan = store.prepare_consolidation().unwrap();
        assert!(matches!(plan, ConsolidationPlan::NeedsConsolidation { .. }));

        // Deterministic consolidation writes <10KB summary and resets git baseline.
        assert!(store.consolidate_deterministically().unwrap());
        let summary = store.load_summary().unwrap().unwrap();
        assert!(summary.len() < MAX_MEMORY_SUMMARY_BYTES);
        assert!(summary.contains("windows-stdin-fix"));
        assert!(summary.contains("Always keep Vault/ updated in Spanish"));

        // Immediately after commit -> baseline is clean again -> UpToDate!
        assert_eq!(
            store.prepare_consolidation().unwrap(),
            ConsolidationPlan::UpToDate
        );
    }
}
