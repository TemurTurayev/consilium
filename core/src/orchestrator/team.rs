use super::{
    conduct::Subtask,
    council::CouncilMember,
    progress,
    resilience::{run_for_candidate, FailoverResult, ModelHealth},
};
use crate::{
    adapters::RunRequest,
    event::AgentEvent,
    quota::{unix_now, QuotaStore},
    safety, standings,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

/// Tests and embedders can run without reading or writing user history.
#[derive(Clone, Default)]
pub struct Session {
    pub history_base: Option<std::path::PathBuf>,
}
tokio::task_local! {pub static SESSION: Option<Session>;}

pub fn post(t: &Subtask, owner: &str, status: &str, detail: &str) {
    progress::emit(&AgentEvent::TeamUpdate {
        id: t.id,
        title: t.title.clone(),
        owner: owner.into(),
        status: status.into(),
        detail: if status == "criterion" {
            detail.to_owned()
        } else {
            detail.chars().take(320).collect()
        },
    })
}

pub fn choose(
    t: &Subtask,
    workers: &[CouncilMember],
    runs: &[Value],
    quota: &QuotaStore,
    health: &ModelHealth,
    avoid: Option<usize>,
) -> Result<(usize, String)> {
    let title = t.title.to_lowercase();
    let similar: Vec<_> = runs
        .iter()
        .filter(|r| r["kind"] == "conduct")
        .map(|r| {
            let tasks: Vec<_> = r["subtasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| {
                    let old = s["title"].as_str().unwrap_or("").to_lowercase();
                    old.split(|c: char| !c.is_alphanumeric()).any(|word| {
                        word.chars().count() >= 4
                            && title
                                .split(|c: char| !c.is_alphanumeric())
                                .any(|w| w == word)
                    })
                })
                .collect();
            json!({"kind":"conduct","subtasks":tasks})
        })
        .collect();
    let rows = standings::tally(&similar).workers;
    let mut scores = vec![];
    for (i, w) in workers.iter().enumerate() {
        let Some(first) = w.ladder.first() else {
            continue;
        };
        let c = &first.candidate;
        let key = format!("{}/{}", c.provider.as_str(), c.model);
        let (wins, n) = rows
            .iter()
            .find(|r| r.model == key)
            .map(|r| (r.first_try, r.subtasks))
            .unwrap_or_default();
        let load = quota
            .totals_since(c.provider, unix_now() - 18000)
            .ok()
            .map(|(a, b)| a.saturating_add(b));
        let tier = crate::catalog::catalog()
            .into_iter()
            .find(|e| e.provider == c.provider && e.model == c.model)
            .map_or("unknown", |e| e.tier);
        let cost = match tier {
            "mid" => 0.0,
            "frontier" => 0.06,
            _ => 0.03,
        };
        // Symmetric Beta(2,2) prior softens sparse first-pass results.
        let score = (wins as f64 + 2.) / (n as f64 + 4.)
            - cost
            - load.map_or(0.08, |l| 0.2 * l as f64 / (100000. + l as f64));
        let unavailable = health.is_signed_out(c.provider)
            || health.is_dead(c.provider, &c.model)
            || health.is_cold(c.provider, &c.model);
        scores.push((
            unavailable,
            avoid == Some(i),
            -score,
            i,
            format!(
                "{key} · similar first pass {wins}/{n} · 5h {} tokens · {tier}",
                load.map_or("?".into(), |l| l.to_string())
            ),
        ));
    }
    scores.sort_by(|a, b| a.partial_cmp(b).unwrap());
    scores
        .into_iter()
        .next()
        .map(|(_, _, _, i, s)| (i, s))
        .ok_or_else(|| anyhow::anyhow!("no team workers"))
}

fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = safety::hardened_git(path).args(args).output()?;
    ensure!(out.status.success(), "git {} failed", args[0]);
    Ok(out.stdout)
}

struct Tree(safety::PreparedWorktree);
impl Drop for Tree {
    fn drop(&mut self) {
        if let Err(e) = safety::remove_worktree(&self.0) {
            tracing::warn!("worktree cleanup: {e}")
        }
    }
}
pub struct Draft {
    base: String,
    patch: Vec<u8>,
    pub result: FailoverResult,
}
impl Draft {
    pub fn pending_summary(&self) -> String {
        let paths = String::from_utf8_lossy(&self.patch)
            .lines()
            .filter(|s| s.starts_with("diff --git "))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{} draft discarded, NOT applied or verified. Proposed files: {paths}",
            self.result.model_used
        )
    }

    pub fn apply(self, path: &Path) -> Result<FailoverResult> {
        ensure!(
            String::from_utf8(git(path, &["rev-parse", "HEAD"])?)?.trim() == self.base,
            "HEAD changed"
        );
        if !self.patch.is_empty() {
            let file = tempfile::NamedTempFile::new()?;
            std::fs::write(file.path(), self.patch)?;
            for check in [true, false] {
                let mut cmd = safety::hardened_git(path);
                cmd.arg("apply");
                if check {
                    cmd.arg("--check");
                }
                ensure!(
                    cmd.arg(file.path()).output()?.status.success(),
                    "patch conflict"
                );
            }
        }
        Ok(self.result)
    }
}

pub struct Pool<'a> {
    pub path: &'a Path,
    pub quota: &'a QuotaStore,
    pub health: &'a ModelHealth,
    pub timeout: Duration,
}
impl Pool<'_> {
    pub fn ready(&self) -> bool {
        git(self.path, &["rev-parse", "--show-prefix"]).is_ok_and(|s| s == b"\n")
            && git(
                self.path,
                &["status", "--porcelain", "--untracked-files=all"],
            )
            .is_ok_and(|s| s.is_empty())
    }
    pub async fn draft(&self, w: &CouncilMember, prompt: String) -> Result<Draft> {
        self.draft_with_method(w, prompt, None).await
    }

    pub(crate) async fn draft_with_method(
        &self,
        w: &CouncilMember,
        prompt: String,
        method: Option<(&Subtask, &super::skills::Library)>,
    ) -> Result<Draft> {
        let dir = tempfile::tempdir()?;
        let tree = Tree(safety::create_detached_worktree(self.path, dir.path())?);
        let p = &tree.0.path;
        let result = run_for_candidate(
            &w.ladder,
            &w.label,
            |c| RunRequest {
                model: Some(c.model.clone()),
                prompt: match method {
                    Some((t, skills)) => {
                        skills.decorate(t, super::skills::Domain::worker(t), c, prompt.clone())
                    }
                    None => prompt.clone(),
                },
                cwd: p.clone(),
                write: true,
                advisory: false,
            },
            self.quota,
            self.health,
            self.timeout,
        )
        .await?;
        git(p, &["add", "-A"])?;
        let base = tree.0.base_commit.clone();
        let patch = git(
            p,
            &["diff", "--cached", "--binary", "--no-ext-diff", &base, "--"],
        )?;
        Ok(Draft {
            base,
            patch,
            result,
        })
    }
}

pub fn transfer_requested(id: u32, notes: &[String]) -> bool {
    let command = format!("#{id} /handoff");
    notes.iter().any(|note| note.trim() == command)
}

pub fn target(note: &str) -> Option<u32> {
    note.split_whitespace()
        .next()
        .and_then(|s| s.strip_prefix('#'))
        .and_then(|s| s.trim_end_matches(':').parse::<u32>().ok())
}

pub fn relevant(id: u32, note: &str) -> bool {
    target(note).is_none_or(|target| target == id)
}

pub fn brief(prompt: &str) -> String {
    format!("{prompt}\nReport one short thesis. Optional second line to conductor only for a NEW risk, improvement, disagreement or uncertainty. Prefix it RISK:, IDEA:, DISAGREE: or UNSURE:. Use RULE key=value for binding shared decisions only. Max 80 words. No repetition.")
}

#[derive(Default)]
pub struct Discussion {
    pub open: Vec<String>,
    used: usize,
}
impl Discussion {
    pub fn report(&mut self, t: &Subtask, owner: &str, text: &str) -> String {
        let mut thesis = String::new();
        let mut summary = String::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let detail = line.to_string();
            if ["RISK:", "IDEA:", "DISAGREE:", "UNSURE:"]
                .iter()
                .any(|tag| detail.starts_with(tag))
            {
                if self
                    .open
                    .iter()
                    .any(|s| s.starts_with(&format!("#{} ", t.id)) && s.ends_with(&detail))
                {
                    continue;
                }
                self.open.push(format!("#{} {owner}: {detail}", t.id));
                post(t, owner, "→ conductor", &detail);
                // Keep every distinct objection in the transcript even after the forwarding budget.
                if self.used + detail.len() > 4096 {
                    continue;
                }
                self.used += detail.len();
            } else if thesis.is_empty() {
                thesis = detail.chars().take(240).collect();
            } else {
                continue;
            }
            summary.extend(detail.chars().take(240));
            summary.push('\n');
        }
        post(
            t,
            owner,
            "checking",
            if thesis.is_empty() {
                "Ready for checks"
            } else {
                &thesis
            },
        );
        summary
    }
}
