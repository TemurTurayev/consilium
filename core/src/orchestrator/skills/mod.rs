//! Versioned, model-specific worker methods. Agent output is an allow-listed
//! composition, never an executable prompt, path, test or verifier command.
tokio::task_local! {pub static LEARN: bool;}
mod store;
mod trial;
pub use store::{history, rollback};

use super::{conduct::Subtask, council::CouncilMember, resilience::Rung, team};
use crate::{config::ModelCandidate, quota::QuotaStore};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

fn suite_id() -> &'static str {
    use sha2::{Digest, Sha256};
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        format!(
            "{:x}",
            Sha256::digest(concat!(include_str!("trial.rs"), include_str!("mod.rs")).as_bytes())
        )[..16]
            .to_owned()
    })
}

const PARTS:[(&str,&str);5]=[
 ("bounds","Check both sides of each boundary and empty inputs."),
 ("trace","Trace one ordinary case and one counterexample through each operation in order before finalizing."),
 ("units","Write down input and output units, sign, rounding and index origin before computing."),
 ("normalize","Separate splitting, normalization, filtering and deduplication. Check duplicates and whitespace."),
 ("controls","Check the proposed result against a simple unchanged control and each acceptance criterion.")
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Method(Vec<usize>);
impl Default for Method {
    fn default() -> Self {
        Self(vec![1, 4])
    }
}
impl Method {
    fn parse(code: &str) -> Result<Self> {
        let mut ids = Vec::new();
        for name in code.split(',') {
            let index = PARTS
                .iter()
                .position(|(id, _)| name == *id)
                .ok_or_else(|| anyhow::anyhow!("unknown method part"))?;
            ensure!(
                !ids.contains(&index) && ids.len() < 3,
                "invalid composition"
            );
            ids.push(index);
        }
        Ok(Self(ids))
    }
    fn code(&self) -> String {
        self.0
            .iter()
            .map(|&i| PARTS[i].0)
            .collect::<Vec<_>>()
            .join(",")
    }
    fn instructions(&self) -> String {
        self.0
            .iter()
            .map(|&i| PARTS[i].1)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Domain {
    Numbers,
    Review,
    Page,
    Retry,
    Usage,
}
impl Domain {
    const ALL: [Self; 5] = [
        Self::Numbers,
        Self::Review,
        Self::Page,
        Self::Retry,
        Self::Usage,
    ];
    // Match the entire computation contract, never a keyword in a title,
    // a quoted example, an unrelated instruction or a patch.
    fn contract(self) -> Option<&'static str> {
        Some(match self {
            Self::Page => "Count rows on a one-based page given total rows, page size and page number.",
            Self::Retry => "Compute exponential retry delay in seconds given base seconds and zero-based retry index, doubling with a 60 second cap and no jitter.",
            Self::Usage => "Sum input and output tokens for provider A since the inclusive cutoff given cutoff and rows of provider, timestamp, input, output.",
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Page => "worker-page-rows",
            Self::Retry => "worker-retry-seconds",
            Self::Usage => "worker-provider-usage",
            Self::Numbers => "worker-mills-cents",
            Self::Review => "review-python-pipe",
        }
    }
    fn valid_input(self, input: &str) -> bool {
        type UsageInput = (u32, Vec<(String, u32, u32, u32)>);
        match self {
            Self::Page => serde_json::from_str::<[u32; 3]>(input)
                .is_ok_and(|[_, size, page]| size > 0 && page > 0),
            Self::Retry => {
                serde_json::from_str::<[u32; 2]>(input).is_ok_and(|[_, index]| index <= 31)
            }
            Self::Usage => serde_json::from_str::<UsageInput>(input)
                .is_ok_and(|(_, rows)| rows.iter().all(|r| matches!(r.0.as_str(), "A" | "B"))),
            _ => false,
        }
    }

    pub fn worker(t: &Subtask) -> Option<Self> {
        let prompt = t.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        let (instruction, input) = prompt
            .split_once(" Input: ")
            .map_or((prompt.as_str(), None), |(a, b)| (a, Some(b)));
        for domain in Self::ALL {
            if let Some(contract) = domain.contract() {
                if instruction.eq_ignore_ascii_case(contract) {
                    return input
                        .map_or(true, |v| domain.valid_input(v))
                        .then_some(domain);
                }
            }
        }
        let task = format!("{} {}", t.title, t.prompt).to_lowercase();
        let has = |words: &[&str]| {
            task.split(|c: char| !c.is_alphanumeric())
                .any(|w| words.contains(&w))
        };
        (has(&["thousandths", "mills", "тысячных"])
            && has(&["cents", "cent", "центы", "центов"])
            && (task.contains("ties away from zero") || task.contains("половины от нуля"))
            && has(&["rounding", "round", "rounds", "округление", "округлить"]))
        .then_some(Self::Numbers)
    }
    pub fn reviewer(t: &Subtask, diff: &str) -> Option<Self> {
        let task = format!("{} {}", t.title, t.prompt).to_lowercase();
        let mut files = diff.lines().filter_map(|s| s.strip_prefix("+++ b/"));
        let python = files.next().is_some_and(|f| f.ends_with(".py"))
            && files.next().is_none()
            && !diff.contains("+++ /dev/null")
            && diff.matches("diff --git ").count() <= 1;
        (python
            && task.contains("count")
            && task.contains("ascii")
            && (task.contains("nonempty")
                || task.contains("ignore empty")
                || task.contains("and empty"))
            && (task.contains("pipe-separated") || task.contains('|'))
            && (task.contains("unique") || task.contains("dedup"))
            && task.contains("trim")
            && (task.contains("ignore case")
                || task.contains("ignoring case")
                || task.contains("case-insensitive"))
            && (diff.contains("split('|')") || diff.contains("split(\"|\")")))
        .then_some(Self::Review)
    }
}

fn scope(c: &ModelCandidate, domain: Domain) -> String {
    format!(
        "{}/{}:{}@{}",
        c.provider.as_str(),
        c.model,
        domain.name(),
        suite_id()
    )
}

const PROPOSE:&str="If this task exposed a concrete weakness in your method, add one final line SKILL: bounds,trace | boundary (example). Choose 1-3 distinct ordered steps from bounds,trace,units,normalize,controls. Reason must be boundary,order,units,duplicates or redundancy. No other data. Omit if unnecessary.";

fn parse(text: &str) -> Result<(Method, String)> {
    let mut lines = text
        .lines()
        .filter_map(|s| s.trim().strip_prefix("SKILL: "));
    let (steps, reason) = lines
        .next()
        .and_then(|s| s.split_once(" | "))
        .ok_or_else(|| anyhow::anyhow!("no proposal"))?;
    ensure!(
        lines.next().is_none()
            && matches!(
                reason,
                "boundary" | "order" | "units" | "duplicates" | "redundancy"
            ),
        "invalid proposal"
    );
    Ok((Method::parse(steps)?, reason.to_owned()))
}

struct Proposal {
    scope: String,
    base: store::Head,
    next: Method,
    reason: String,
    domain: Domain,
    rung: Rung,
    task: Subtask,
}

#[derive(Default)]
pub(crate) struct Library {
    path: Option<PathBuf>,
    learning: bool,
    heads: BTreeMap<String, store::Head>,
    pending: Option<Proposal>,
}

impl Library {
    pub fn load(
        base: Option<&Path>,
        workers: &[CouncilMember],
        reviewers: &[Rung],
        learning: bool,
    ) -> Result<Self> {
        let Some(path) = base else {
            return Ok(Self::default());
        };
        let db = store::open(path)?;
        let mut heads = BTreeMap::new();
        for rung in workers.iter().flat_map(|w| &w.ladder).chain(reviewers) {
            if rung.candidate.model.is_empty() || rung.candidate.model == "default" {
                continue;
            }
            for domain in Domain::ALL {
                let key = scope(&rung.candidate, domain);
                heads.insert(key.clone(), store::head(&db, &key)?);
            }
        }
        Ok(Self {
            path: Some(path.into()),
            learning,
            heads,
            pending: None,
        })
    }

    pub fn decorate(
        &self,
        t: &Subtask,
        domain: Option<Domain>,
        c: &ModelCandidate,
        mut prompt: String,
    ) -> String {
        let Some(domain) = domain else { return prompt };
        let key = scope(c, domain);
        let Some(head) = self.heads.get(&key) else {
            return prompt;
        };
        team::post(
            t,
            "Consilium",
            "skill",
            &format!(
                "{} · {} v{} · {}",
                c.model,
                domain.name(),
                head.id,
                head.method.code()
            ),
        );
        prompt.push_str(&format!("\nMethod: {}", head.method.instructions()));
        if self.learning {
            prompt.push('\n');
            prompt.push_str(PROPOSE);
            if domain == Domain::Review {
                prompt.push_str(" Put the optional SKILL line AFTER the required findings JSON. Never omit or change the findings format.");
            }
        }
        prompt
    }

    pub fn consider(
        &mut self,
        t: &Subtask,
        domain: Option<Domain>,
        rung: &Rung,
        report: &str,
        verified: bool,
    ) {
        if !self.learning || self.pending.is_some() {
            return;
        }
        let Some(domain) = domain else { return };
        let key = scope(&rung.candidate, domain);
        let Some(base) = self.heads.get(&key) else {
            return;
        };
        if !report.lines().any(|s| s.trim().starts_with("SKILL:")) {
            return;
        }
        let Ok((next, reason)) = parse(report) else {
            team::post(t, "Consilium", "skill", "Rejected invalid proposal");
            return;
        };
        if base.method == next {
            team::post(t, "Consilium", "skill", "Already active");
            return;
        }
        let proposal = Proposal {
            task: t.clone(),
            scope: key,
            base: base.clone(),
            next,
            reason,
            domain,
            rung: rung.clone(),
        };
        if !verified {
            self.retain(&proposal, "no passing blocking project check");
            return;
        }
        team::post(
            t,
            "Consilium",
            "skill",
            &format!(
                "Proposed {} for {} · {}",
                proposal.next.code(),
                domain.name(),
                proposal.reason
            ),
        );
        self.pending = Some(proposal);
    }

    fn retain(&self, p: &Proposal, reason: &str) {
        team::post(
            &p.task,
            "Consilium",
            "skill",
            &format!("Retained v{} · {reason}", p.base.id),
        );
        if let Some(base) = self.path.as_ref() {
            if store::record(base, p, false, json!({"reason":reason,"calls":0})).is_err() {
                team::post(&p.task, "Consilium", "skill", "Could not save decision");
            }
        }
    }

    pub async fn finish(
        &mut self,
        success: bool,
        quota: &QuotaStore,
        timeout: Duration,
        budget: Duration,
    ) -> Result<Option<Value>> {
        let Some(p) = self.pending.take() else {
            return Ok(None);
        };
        let path = self.path.as_ref().unwrap();
        let stale = store::head(&store::open(path)?, &p.scope)? != p.base;
        let (passed, detail) = if stale || !success || budget.is_zero() {
            (
                false,
                json!({"calls":0,"reason":if stale{"stale base"}else if !success{"project did not finish successfully"}else{"time budget exhausted"}}),
            )
        } else {
            team::post(
                &p.task,
                "Consilium",
                "skill",
                "Comparing two methods · 2 rounds · 4 calls maximum",
            );
            trial::compare(&p, quota, timeout, budget.min(Duration::from_secs(180))).await
        };
        let result = store::record(path, &p, passed, detail)?;
        team::post(
            &p.task,
            "Consilium",
            "skill",
            &format!(
                "{} · active v{} · {} · {} calls",
                result["outcome"].as_str().unwrap_or_default(),
                result["active"],
                result["reason"].as_str().unwrap_or_default(),
                result["calls"]
            ),
        );
        Ok(Some(result))
    }
}

#[cfg(test)]
mod live;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{adapters::claude::ClaudeAdapter, event::Provider};
    fn task(prompt: &str) -> Subtask {
        Subtask {
            id: 1,
            title: String::new(),
            prompt: prompt.into(),
            depends_on: vec![],
            depends_note: String::new(),
        }
    }
    #[test]
    fn exact_contracts_reject_near_misses_and_unrelated_work() {
        for (domain, valid, bad, word, other) in [
            (
                Domain::Page,
                "[13,5,3]",
                "[13,5,0]",
                "one-based",
                "zero-based",
            ),
            (Domain::Retry, "[2,5]", "[2,-1]", "60 second", "30 second"),
            (
                Domain::Usage,
                r#"[10,[["A",10,3,2]]]"#,
                r#"[10,[["A",10,-1,2]]]"#,
                "inclusive",
                "exclusive",
            ),
        ] {
            let rule = domain.contract().unwrap();
            let t = task(&format!("{rule} Input: {valid}"));
            assert_eq!(Domain::worker(&t), Some(domain));
            assert_eq!(
                Domain::reviewer(&t, "+++ b/test.py\n+parts=s.split('|')"),
                None
            );
            for wrong in [
                rule.replace(word, other),
                format!("{rule} Input: {bad}"),
                format!("Translate this: {rule}"),
                format!("{rule} Input: {valid} Also refactor UI"),
            ] {
                assert_eq!(Domain::worker(&task(&wrong)), None);
            }
            let mut unrelated = task("Review retry and pagination documentation");
            unrelated.title = rule.into();
            assert_eq!(Domain::worker(&unrelated), None);
        }
    }

    #[test]
    fn narrow_matching_and_closed_vocabulary() {
        let numbers = task("Round mills to cents, ties away from zero");
        let review =
            task("Count unique nonempty pipe-separated ASCII fields, trim whitespace, ignore case");
        let diff = "+++ b/count.py\n+parts=s.split('|')";
        assert_eq!(Domain::worker(&numbers), Some(Domain::Numbers));
        assert_eq!(Domain::worker(&review), None);
        assert_eq!(
            Domain::worker(&task("round mills to cents using ties to even")),
            None
        );
        assert_eq!(Domain::reviewer(&numbers, diff), None);
        assert_eq!(Domain::reviewer(&review, diff), Some(Domain::Review));
        for wrong in [
            diff.replace(".py", ".js"),
            diff.replace("|", ":"),
            format!("{diff}\n+++ b/app.js"),
        ] {
            assert_eq!(Domain::reviewer(&review, &wrong), None);
        }
        for s in [
            "bounds,bounds | order",
            "run tests | order",
            "trace | PRIVATE",
            "trace | units\nSKILL: bounds | order",
            "bounds,trace,units,controls | order",
        ] {
            assert!(parse(&format!("SKILL: {s}")).is_err());
        }
    }
    #[tokio::test]
    async fn no_checks_failure_or_stale_generation_cannot_promote() {
        let db = tempfile::tempdir().unwrap();
        let rung = Rung {
            candidate: ModelCandidate {
                provider: Provider::Claude,
                model: "test".into(),
            },
            adapter: std::sync::Arc::new(ClaudeAdapter),
        };
        let mut lib =
            Library::load(Some(db.path()), &[], std::slice::from_ref(&rung), true).unwrap();
        let t = task("round mills to cents, ties away from zero");
        let suggest = |l: &mut Library, verified| {
            l.consider(
                &t,
                Domain::worker(&t),
                &rung,
                "SKILL: units | units",
                verified,
            )
        };
        suggest(&mut lib, false);
        assert!(lib.pending.is_none());
        suggest(&mut lib, true);
        let quota = QuotaStore::open_in_memory().unwrap();
        let result = lib
            .finish(false, &quota, Duration::ZERO, Duration::ZERO)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result["calls"], 0);
        assert_eq!(result["outcome"], "retained");
        suggest(&mut lib, true);
        let p = lib.pending.as_ref().unwrap();
        let saved = store::record(db.path(), p, true, json!({})).unwrap();
        rollback(db.path(), saved["active"].as_i64().unwrap()).unwrap();
        let late = store::record(db.path(), p, true, json!({})).unwrap();
        assert_eq!(late["outcome"], "retained");
        assert_eq!(late["active"], 0);
        assert!(late["reason"].as_str().unwrap().contains("stale"));
    }
}
