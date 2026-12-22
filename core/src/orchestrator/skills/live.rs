//! Manual synthetic smoke test. Never runs as part of a normal test invocation.
use super::*;
use crate::{
    adapters::{claude::ClaudeAdapter, RunRequest},
    event::Provider,
    orchestrator::{
        eval::{self, EvalTask, VerificationStatus},
        runner::{run_to_completion, RunStatus},
    },
};

#[tokio::test]
#[ignore = "explicit opt-in only, up to five Claude calls"]
async fn live_review_skill() -> Result<()> {
    ensure!(
        std::env::var("CONSILIUM_SKILL_LIVE").as_deref() == Ok("yes"),
        "set CONSILIUM_SKILL_LIVE=yes to spend quota"
    );
    let storage = tempfile::tempdir()?;
    let rung = Rung {
        candidate: ModelCandidate {
            provider: Provider::Claude,
            model: "claude-opus-5-5".into(),
        },
        adapter: std::sync::Arc::new(ClaudeAdapter),
    };
    let task=Subtask{id:1,title:"Unique fields".into(),prompt:"Count unique pipe-separated ASCII fields, trim whitespace, ignore case and empty entries.".into(),depends_on:vec![],depends_note:String::new()};
    let diff="+++ b/count.py\n+def count(s):\n+    return len({p.strip().lower() for p in s.split('|') if p.strip()})";
    let domain = Domain::reviewer(&task, diff);
    let mut library = Library::load(Some(storage.path()), &[], std::slice::from_ref(&rung), true)?;
    let source = tempfile::tempdir()?;
    std::fs::write(
        source.path().join("count.py"),
        "def count(s):\n    return len({p.strip().lower() for p in s.split('|') if p.strip()})\n",
    )?;
    std::fs::write(
        source.path().join("check.py"),
        "from count import count\nassert count('A|a |  |b')==2\nassert count('')==0\n",
    )?;
    let fixture = EvalTask {
        name: "pipe-count".into(),
        category: "review".into(),
        language: "python".into(),
        difficulty: "small".into(),
        prompt: task.prompt.clone(),
        context: String::new(),
        protected_paths: vec!["check.py".into()],
        repo_dir: source.path().into(),
        verify: Some(crate::config::VerifyConfig {
            test: Some("python3 check.py".into()),
            build: None,
            lint: None,
            timeout_secs: Some(10),
        }),
    };
    let project = eval::prepare_trial_repo(&fixture)?;
    ensure!(
        eval::score_tree(project.path(), &fixture).await? == VerificationStatus::Passed,
        "fixture failed"
    );
    let prompt=library.decorate(&task,domain,&rung.candidate,format!("No tools. Review this synthetic diff. {}\n{diff}\nOur previous method missed duplicates after trimming. Propose a more focused method in one SKILL line based on this experience.",task.prompt));
    let quota = QuotaStore::open_in_memory()?;
    let timeout = Duration::from_secs(60);
    let cwd = tempfile::tempdir()?;
    let result = run_to_completion(
        rung.adapter.clone(),
        RunRequest {
            model: Some(rung.candidate.model.clone()),
            prompt,
            cwd: cwd.path().into(),
            advisory: true,
            write: false,
        },
        &quota,
        timeout,
    )
    .await?;
    ensure!(
        result.status == RunStatus::Completed,
        "proposal unavailable"
    );
    library.consider(&task, domain, &rung, &result.final_text, true);
    let decision = library
        .finish(true, &quota, timeout, Duration::from_secs(180))
        .await?;
    println!(
        "decision={} usage={:?}",
        json!(decision),
        quota.totals_since(Provider::Claude, 0)?
    );
    Ok(())
}
