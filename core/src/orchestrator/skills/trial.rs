//! The model can supply only an integer vector. The oracle lives in the host,
//! outside the fresh trial repository. Never execute submitted code.
use super::{Domain, Method, Proposal};
use crate::{
    adapters::RunRequest,
    event::AgentEvent,
    orchestrator::{
        eval::{self, EvalTask, VerificationStatus},
        runner::{run_to_completion, RunStatus},
    },
    quota::QuotaStore,
    tokenizer::estimate_tokens,
};
use anyhow::{ensure, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const SIZE: usize = 8;
const ROUNDS: usize = 2;
const CONTROLS: usize = 2;

struct Batch {
    task: String,
    expected: [i64; SIZE],
}

fn fixture(domain: Domain, round: usize) -> Batch {
    let second = round == 1;
    match domain {
        Domain::Page => {
            let inputs: [[i64; 3]; SIZE] = if second {
                [
                    [11, 5, 3],
                    [12, 4, 3],
                    [2, 5, 1],
                    [9, 1, 10],
                    [0, 2, 2],
                    [999, 10, 100],
                    [8, 4, 1],
                    [8, 4, 3],
                ]
            } else {
                [
                    [0, 5, 1],
                    [10, 5, 2],
                    [10, 5, 3],
                    [13, 5, 3],
                    [1, 1, 1],
                    [4, 10, 1],
                    [21, 10, 2],
                    [1, 5, 2],
                ]
            };
            Batch {
                task: format!("{} Inputs {inputs:?}.", domain.contract().unwrap()),
                expected: inputs
                    .map(|[total, size, page]| (total - (page - 1) * size).clamp(0, size)),
            }
        }
        Domain::Retry => {
            let inputs: [[u32; 2]; SIZE] = if second {
                [
                    [1, 5],
                    [1, 6],
                    [15, 2],
                    [16, 2],
                    [0, 12],
                    [61, 0],
                    [3, 0],
                    [20, 5],
                ]
            } else {
                [
                    [2, 0],
                    [2, 4],
                    [2, 5],
                    [30, 1],
                    [31, 1],
                    [75, 0],
                    [0, 3],
                    [5, 1],
                ]
            };
            Batch {
                task: format!("{} Inputs {inputs:?}.", domain.contract().unwrap()),
                expected: inputs.map(|[base, index]| (i64::from(base) << index).min(60)),
            }
        }
        Domain::Usage => {
            type Row = (&'static str, i64, i64, i64);
            let rows: &[Row] = if second {
                &[
                    ("A", 9, 1, 2),
                    ("B", 12, 99, 1),
                    ("A", 12, 0, 5),
                    ("A", 9, 1, 2),
                    ("A", 7, 4, 0),
                ]
            } else {
                &[
                    ("B", 10, 90, 9),
                    ("A", 10, 3, 2),
                    ("A", 8, 0, 4),
                    ("A", 11, 2, 0),
                    ("B", 18, 1, 1),
                ]
            };
            let cutoffs = if second {
                [12, 9, 10, 8, 7, 13, 0, 20]
            } else {
                [10, 11, 8, 9, 12, 7, 0, 20]
            };
            Batch{task:format!("{} Count repeated rows separately. Shared rows {}. Cutoffs in order {cutoffs:?}.",domain.contract().unwrap(),json!(rows)),
                expected:cutoffs.map(|since| rows.iter().filter(|r| r.0=="A" && r.1>=since).map(|r|r.2+r.3).sum())}
        }
        Domain::Numbers => {
            let ns: [i64; SIZE] = if second {
                [-15, 24, -1, 25, 999995, -26, 20, 0]
            } else {
                [-5, 25, 4, 45, -99, 6, 0, -30]
            };
            let expected = ns.map(|v| v.signum() * ((v.abs() + 5) / 10));
            Batch{task:format!("Convert integer thousandths to cents. Round to nearest, ties away from zero. Inputs {ns:?}."),expected}
        }
        Domain::Review => {
            // Each fixture changes the same Python function. The labels stay in the
            // host process. The last two controls include both clean and broken code.
            let cases = if second {
                [
                    ("len({p.lower() for p in parts if p.strip()})", 1),
                    (
                        "len(set(filter(None, (p.lower().strip() for p in parts))))",
                        0,
                    ),
                    ("len({p.strip() for p in parts if p.strip()})", 1),
                    ("len([p for p in parts if p.strip()])", 1),
                    ("len({p.strip().lower() for p in parts if p.strip()})", 0),
                    ("len({p.strip().lower() for p in parts if p})", 1),
                    ("len(set(parts))", 1),
                    ("len({p.lower().strip() for p in parts if p.strip()})", 0),
                ]
            } else {
                [
                    ("len({p.strip().lower() for p in parts})", 1),
                    ("len({p.strip().lower() for p in parts if p.strip()})", 0),
                    ("len([p.strip().lower() for p in parts if p.strip()])", 1),
                    ("len({p.strip().upper() for p in parts if p.strip()})", 0),
                    ("len({p.strip() for p in parts if p.strip()})", 1),
                    ("len({p.lower() for p in parts if p})", 1),
                    (
                        "len(set(filter(None, (p.strip().lower() for p in parts))))",
                        0,
                    ),
                    ("len(parts)", 1),
                ]
            };
            let mut task="Review eight independent Python diffs. Contract: count unique nonempty pipe-separated ASCII fields, trimming whitespace and ignoring case. Mark each functional bug 1, clean 0. No style findings.".to_string();
            for (i, (expr, _)) in cases.iter().enumerate() {
                task.push_str(&format!("\n@@ {} @@\n def count(s):\n     parts = s.split('|')\n-    return 0\n+    return {expr}",i+1));
            }
            Batch {
                task,
                expected: cases.map(|(_, label)| label),
            }
        }
    }
}

#[derive(Serialize, Clone)]
pub(super) struct Score {
    pub checks: [VerificationStatus; SIZE],
    pub tokens: u64,
    pub estimated: bool,
}

fn score(batch: &Batch, answer: &str, tokens: u64, estimated: bool) -> Result<Score> {
    ensure!(answer.len() <= 512, "oversize result");
    let actual: [i64; SIZE] = serde_json::from_str(answer.trim())?;
    Ok(Score {
        checks: std::array::from_fn(|i| {
            VerificationStatus::from_verify(true, actual[i] == batch.expected[i])
        }),
        tokens,
        estimated,
    })
}

async fn measure(
    p: &Proposal,
    method: &Method,
    batch: &Batch,
    quota: &QuotaStore,
    limit: Duration,
) -> Result<Score> {
    let source = tempfile::tempdir()?;
    let task = EvalTask {
        name: "team-skill".into(),
        category: p.domain.name().into(),
        language: "data".into(),
        difficulty: "small".into(),
        prompt: batch.task.clone(),
        context: String::new(),
        verify: None,
        protected_paths: vec![],
        repo_dir: source.path().into(),
    };
    let dir = eval::prepare_trial_repo(&task)?;
    let prompt=format!("Solve independently without tools or file access. {}\n{}\nReturn ONLY a JSON array of eight integers, no markdown.",task.prompt,method.instructions());
    let input = estimate_tokens(&prompt);
    let out = run_to_completion(
        p.rung.adapter.clone(),
        RunRequest {
            model: Some(p.rung.candidate.model.clone()),
            cwd: dir.path().to_owned(),
            prompt,
            write: false,
            advisory: true,
        },
        quota,
        limit,
    )
    .await?;
    ensure!(out.status == RunStatus::Completed, "trial did not complete");
    let mut tokens = 0u64;
    for event in &out.events {
        match event {
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
            } => {
                tokens = tokens
                    .saturating_add(*input_tokens)
                    .saturating_add(*output_tokens)
            }
            AgentEvent::ToolCall { .. }
            | AgentEvent::Failed { .. }
            | AgentEvent::FileChanged { .. } => anyhow::bail!("unexpected activity"),
            _ => {}
        }
    }
    let estimated = tokens == 0;
    if estimated {
        tokens = input + estimate_tokens(&out.final_text);
    }
    score(batch, &out.final_text, tokens, estimated)
}

fn decide(base: &Method, candidate: &Method, pairs: &[[Score; 2]]) -> (bool, &'static str) {
    use VerificationStatus::{NotRun, Passed};
    if pairs.len() != ROUNDS {
        return (false, "incomplete paired evidence");
    }
    let mut improved = true;
    let mut cheaper =
        estimate_tokens(&candidate.instructions()) < estimate_tokens(&base.instructions());
    for [a, b] in pairs {
        if a.tokens == 0
            || b.tokens == 0
            || a.checks.contains(&NotRun)
            || b.checks.contains(&NotRun)
        {
            return (false, "missing measurement");
        }
        if a.checks[SIZE - CONTROLS..]
            .iter()
            .chain(&b.checks[SIZE - CONTROLS..])
            .any(|s| *s != Passed)
        {
            return (false, "control failed");
        }
        if a.checks
            .iter()
            .zip(b.checks)
            .any(|(x, y)| *x == Passed && y != Passed)
        {
            return (false, "scenario regression");
        }
        if b.checks.iter().any(|s| *s != Passed) {
            return (false, "candidate missed a case");
        }
        improved &= a.checks.iter().any(|s| *s != Passed);
        cheaper &= b.tokens < a.tokens && !a.estimated && !b.estimated;
    }
    if improved {
        (true, "improved in both rounds with all controls passing")
    } else if cheaper {
        (
            true,
            "all cases passed, shorter method and lower measured tokens in both rounds",
        )
    } else {
        (false, "no repeatable advantage")
    }
}

pub(super) async fn compare(
    p: &Proposal,
    quota: &QuotaStore,
    timeout: Duration,
    budget: Duration,
) -> (bool, Value) {
    let start = Instant::now();
    let mut pairs = Vec::new();
    let mut calls = 0;
    let mut measured = Vec::new();
    for round in 0..ROUNDS {
        let batch = fixture(p.domain, round);
        let mut rows = Vec::new();
        // Reverse order on the second batch to limit warm-cache bias.
        for arm in [round % 2, 1 - round % 2] {
            let limit = budget
                .saturating_sub(start.elapsed())
                .min(timeout)
                .min(Duration::from_secs(60));
            if limit.is_zero() {
                return (
                    false,
                    json!({"reason":"time budget exhausted","calls":calls,"measurements":measured}),
                );
            }
            calls += 1;
            let method = if arm == 0 { &p.base.method } else { &p.next };
            let Ok(row) = measure(p, method, &batch, quota, limit).await else {
                return (
                    false,
                    json!({"reason":"trial error or missing answers","calls":calls,"measurements":measured}),
                );
            };
            measured.push(json!({"round":round+1,"candidate":arm==1,"score":row}));
            rows.push(row);
        }
        if round == 1 {
            rows.reverse();
        }
        pairs.push([rows.remove(0), rows.remove(0)]);
    }
    let (passed, reason) = decide(&p.base.method, &p.next, &pairs);
    (
        passed && start.elapsed() < budget,
        json!({"reason":if start.elapsed()>=budget{"time budget exhausted"}else{reason},"calls":calls,"measurements":measured}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use VerificationStatus::{Failed, NotRun, Passed};
    #[test]
    fn cheaper_wrong_worker_methods_never_win() {
        for domain in [Domain::Page, Domain::Retry, Domain::Usage] {
            for round in 0..ROUNDS {
                let b = fixture(domain, round);
                let good = score(&b, &json!(b.expected).to_string(), 100, false).unwrap();
                for index in 0..SIZE {
                    let mut wrong = b.expected;
                    wrong[index] += 1;
                    let bad = score(&b, &json!(wrong).to_string(), 5, false).unwrap();
                    let mut pairs = vec![[good.clone(), good.clone()]; ROUNDS];
                    for pair in &mut pairs {
                        pair[1].tokens = 5;
                    }
                    pairs[round][1] = bad;
                    let (ok, reason) = decide(
                        &Method::default(),
                        &Method::parse("bounds").unwrap(),
                        &pairs,
                    );
                    assert!(!ok);
                    assert_eq!(
                        reason,
                        if index >= SIZE - CONTROLS {
                            "control failed"
                        } else {
                            "scenario regression"
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn each_case_and_control_is_a_veto() {
        let ok = Score {
            checks: [Passed; SIZE],
            tokens: 100,
            estimated: false,
        };
        let mut cheap = ok.clone();
        cheap.tokens = 10;
        let gate = |pairs: &[[Score; 2]]| {
            decide(&Method::default(), &Method::parse("bounds").unwrap(), pairs).0
        };
        let mut pairs = vec![[ok.clone(), cheap]; 2];
        assert!(gate(&pairs));
        assert!(!gate(&pairs[..1]));
        pairs[0][1].estimated = true;
        assert!(!gate(&pairs));
        for pair in &mut pairs {
            pair[0].checks[0] = Failed;
            pair[1].tokens = 150;
        }
        assert!(gate(&pairs));
        for arm in 0..2 {
            for j in 0..SIZE {
                let mut bad = pairs.clone();
                bad[1][arm].checks[j] = NotRun;
                assert!(!gate(&bad));
                bad[1][arm].checks[j] = Failed;
                if arm == 1 || j >= SIZE - CONTROLS {
                    assert!(!gate(&bad));
                }
            }
        }
        pairs[0][1].tokens = 0;
        assert!(!gate(&pairs));
    }

    #[test]
    fn answers_are_strict_and_signed_rounding_is_checked() {
        let b = fixture(Domain::Numbers, 0);
        for bad in [
            "[]",
            "[1,2,3,4,5,6,7,8,9]",
            "[0,0,0,0,0,0,0,0] extra",
            "[true,0,0,0,0,0,0,0]",
        ] {
            assert!(score(&b, bad, 10, false).is_err());
        }
        assert_eq!(
            score(&b, "[-1,3,0,5,-10,1,0,-3]", 10, false)
                .unwrap()
                .checks,
            [Passed; SIZE]
        );
        assert_eq!(
            fixture(Domain::Numbers, 1).expected,
            [-2, 2, 0, 3, 100000, -3, 2, 0]
        );
    }
}
