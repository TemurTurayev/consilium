use super::{Adapter, FailureKind, RunRequest};
use crate::event::{AgentEvent, Provider};
use tokio::process::Command;

pub struct CodexAdapter;

impl Adapter for CodexAdapter {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn cli_binary(&self) -> &'static str {
        "codex"
    }

    fn build_command(&self, req: &RunRequest) -> Command {
        let mut cmd = Command::new(self.cli_binary());
        cmd.arg("exec").arg("--json");
        // codex refuses to run outside a trusted/git directory. Advisory runs
        // (council/review — read-only deliberation) may legitimately run
        // anywhere, so they opt out; execution/write runs keep the safeguard.
        if req.advisory {
            cmd.arg("--skip-git-repo-check");
        }
        if req.write {
            cmd.arg("--sandbox").arg("workspace-write");
        }
        if let Some(model) = req.explicit_model() {
            cmd.arg("-m").arg(model);
        }
        // A prompt too long for the command line is read from stdin instead:
        // `codex exec -` takes its instructions from there.
        if req.prompt_fits_argv() {
            cmd.arg(&req.prompt);
        } else {
            cmd.arg("-");
        }
        cmd.current_dir(&req.cwd);
        cmd
    }

    fn stdin_input(&self, req: &RunRequest) -> Option<String> {
        (!req.prompt_fits_argv()).then(|| req.prompt.clone())
    }

    fn classify_failure(&self, error: &str) -> FailureKind {
        let e = error.to_ascii_lowercase();
        if e.contains("model is not supported") {
            FailureKind::ModelUnavailable
        } else if e.contains("401 unauthorized: missing bearer") {
            // The API's answer to a codex with no sign-in at all (codex-cli
            // 0.160.1). Checked before the rate limit: the message ends in
            // random request ids that can spell "429". Any other 401 — a
            // tool's, an MCP server's — is not codex's own sign-in.
            FailureKind::Unauthenticated
        } else if e.contains("usage limit") || e.contains("rate limit") || e.contains("429") {
            FailureKind::RateLimited
        } else {
            FailureKind::Transient
        }
    }

    fn parse_line(&self, line: &str) -> Vec<AgentEvent> {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            return Vec::new();
        };
        match v["type"].as_str() {
            Some("thread.started") => vec![AgentEvent::SessionStarted {
                session_id: v["thread_id"].as_str().unwrap_or_default().to_string(),
                provider: Provider::Codex,
                // Real thread.started (codex-cli 0.139) carries no model field — stays None.
                model: None,
            }],
            Some("item.completed") => {
                let item = &v["item"];
                match item["type"].as_str() {
                    Some("agent_message") => vec![AgentEvent::Message {
                        text: item["text"].as_str().unwrap_or_default().to_string(),
                    }],
                    Some("reasoning") => vec![AgentEvent::Thinking {
                        text: item["text"].as_str().unwrap_or_default().to_string(),
                    }],
                    // TODO(M2): real codex may emit file-change items — inspect Task 9 recording and map them to AgentEvent::FileChanged instead of the catch-all.
                    Some(other) => vec![AgentEvent::ToolCall {
                        name: other.to_string(),
                        detail: item.to_string(),
                    }],
                    None => Vec::new(),
                }
            }
            Some("turn.completed") => {
                let mut events = Vec::new();
                if let Some(u) = v.get("usage") {
                    // OpenAI semantics: cached_input_tokens is a SUBSET of input_tokens — do
                    // NOT sum (unlike Claude, where cache tokens are disjoint additions).
                    // M2 quota-$ conversion will use the cached share for discount math.
                    events.push(AgentEvent::Usage {
                        input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                        output_tokens: u["output_tokens"].as_u64().unwrap_or(0)
                            + u["reasoning_output_tokens"].as_u64().unwrap_or(0),
                    });
                }
                events.push(AgentEvent::Completed { result: None });
                events
            }
            Some("turn.failed") | Some("error") => vec![AgentEvent::Failed {
                error: v["error"]["message"]
                    .as_str()
                    .or(v["message"].as_str())
                    .unwrap_or("unknown error")
                    .to_string(),
            }],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::FailureKind;
    use crate::event::{AgentEvent, Provider};

    const FIXTURE: &str = include_str!("../../tests/fixtures/codex/basic_session.jsonl");

    fn parse_all(raw: &str) -> Vec<AgentEvent> {
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .flat_map(|l| CodexAdapter.parse_line(l))
            .collect()
    }

    #[test]
    fn parses_basic_session_fixture() {
        let events = parse_all(FIXTURE);
        assert!(
            matches!(&events[0], AgentEvent::SessionStarted { provider: Provider::Codex, session_id, .. } if session_id == "th_1")
        );
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "command_execution")
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::Message { text } if text == "ok")));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Usage {
                input_tokens: 40,
                output_tokens: 8
            }
        )));
        assert!(matches!(
            events.last().unwrap(),
            AgentEvent::Completed { .. }
        ));
    }

    #[test]
    fn turn_failed_maps_to_failed() {
        let line = r#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#;
        let events = CodexAdapter.parse_line(line);
        assert!(
            matches!(&events[0], AgentEvent::Failed { error } if error == "usage limit reached")
        );
    }

    #[test]
    fn garbage_line_yields_no_events() {
        assert!(CodexAdapter.parse_line("???").is_empty());
        assert!(CodexAdapter
            .parse_line(r#"{"type":"unknown.kind"}"#)
            .is_empty());
    }

    fn command_args(advisory: bool, write: bool) -> Vec<String> {
        let req = RunRequest {
            prompt: "hi".into(),
            model: Some("gpt-5.5".into()),
            cwd: std::env::temp_dir(),
            advisory,
            write,
        };
        CodexAdapter
            .build_command(&req)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn build_command_uses_exec_json() {
        let args = command_args(false, false);
        assert_eq!(args[0], "exec");
        assert!(args.contains(&"--json".to_string()));
        assert!(args.windows(2).any(|w| w == ["-m", "gpt-5.5"]));
        assert_eq!(args.last().unwrap(), "hi");
    }

    #[test]
    fn advisory_run_skips_git_repo_check() {
        let args = command_args(true, false);
        assert!(args.contains(&"--skip-git-repo-check".to_string()));
    }

    #[test]
    fn execution_run_keeps_git_repo_safeguard() {
        let args = command_args(false, false);
        assert!(!args.contains(&"--skip-git-repo-check".to_string()));
    }

    #[test]
    fn write_run_enables_scoped_edits() {
        let args = command_args(false, true);
        assert!(args
            .windows(2)
            .any(|w| w == ["--sandbox", "workspace-write"]));
    }

    #[test]
    fn deliberation_run_has_no_write_flags() {
        let args = command_args(false, false);
        assert!(!args.contains(&"--sandbox".to_string()));
    }

    #[test]
    fn usage_does_not_double_count_cached_subset() {
        let line = r#"{"type":"turn.completed","usage":{"input_tokens":140,"cached_input_tokens":100,"output_tokens":6,"reasoning_output_tokens":4}}"#;
        let events = CodexAdapter.parse_line(line);
        assert!(matches!(
            &events[0],
            AgentEvent::Usage {
                input_tokens: 140,
                output_tokens: 10
            }
        ));
    }

    #[test]
    fn classifies_model_unavailable() {
        let e = r#"{"type":"error","status":400,"error":{"type":"invalid_request_error","message":"The 'gpt-bogus' model is not supported when using Codex with a ChatGPT account."}}"#;
        assert_eq!(
            CodexAdapter.classify_failure(e),
            FailureKind::ModelUnavailable
        );
    }

    #[test]
    fn classifies_rate_limit() {
        assert_eq!(
            CodexAdapter.classify_failure("stream error: usage limit reached"),
            FailureKind::RateLimited
        );
    }

    #[test]
    fn context_length_error_is_transient_not_model_unavailable() {
        let msg = "This model's maximum context length is 4096 tokens. You requested 8000.";
        assert_eq!(CodexAdapter.classify_failure(msg), FailureKind::Transient);
    }

    /// Runs only when real fixtures have been recorded via script/record_fixtures.sh.
    #[test]
    fn parses_recorded_real_output_if_present() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/codex/recorded/basic.jsonl"
        );
        let Ok(raw) = std::fs::read_to_string(path) else {
            eprintln!("skipped: no recorded fixture");
            return;
        };
        if raw.trim().is_empty() {
            eprintln!("skipped: empty recorded fixture");
            return;
        }
        let events = parse_all(&raw);
        assert!(matches!(
            events.first(),
            Some(AgentEvent::SessionStarted { .. })
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::Message { .. })));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Usage { .. })));
        // Recorded from codex-cli 0.160.1 (2026-11-17).
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::Usage {
                input_tokens: 17204,
                output_tokens: 5
            }
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::Completed { .. })));
    }

    /// Real codex-cli 0.160.1 stream for a model the account cannot run
    /// (`gpt-5.5` on a ChatGPT plan that no longer offers it, 2026-11-17). The
    /// first terminal event must be a failure classified as "model unavailable"
    /// so the failover ladder marks it dead and moves on.
    #[test]
    fn recorded_unsupported_model_fails_as_model_unavailable() {
        let raw = include_str!("../../tests/fixtures/codex/recorded/model_unavailable.jsonl");
        let events = parse_all(raw);
        let first_terminal = events
            .iter()
            .find(|e| matches!(e, AgentEvent::Failed { .. } | AgentEvent::Completed { .. }));
        let Some(AgentEvent::Failed { error }) = first_terminal else {
            panic!("expected a Failed terminal event, got: {events:?}");
        };
        assert_eq!(
            CodexAdapter.classify_failure(error),
            FailureKind::ModelUnavailable
        );
    }

    /// Real codex-cli 0.160.1 output with no saved sign-in (recorded
    /// 2026-11-22 against an empty CODEX_HOME; the ids are replaced): first the reconnect notices,
    /// then the turn's failure.
    #[test]
    fn classifies_a_signed_out_codex_as_unauthenticated() {
        let lines = [
            r#"{"type":"error","message":"Reconnecting... 2/5 (unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: wss://api.openai.com/v1/responses, cf-ray: 0123456789abcdef-XXX)"}"#,
            r#"{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, cf-ray: 0123456789abcdef-XXX, request id: req_0123456789abcdef0123456789abcdef"}}"#,
        ];
        for line in lines {
            let events = CodexAdapter.parse_line(line);
            let Some(AgentEvent::Failed { error }) = events.first() else {
                panic!("expected Failed, got {events:?}");
            };
            assert_eq!(
                CodexAdapter.classify_failure(error),
                FailureKind::Unauthenticated,
                "{error}"
            );
        }
    }

    /// Request ids are random hex. One that happens to contain "429" must not
    /// turn a sign-out into a rate limit.
    #[test]
    fn a_request_id_cannot_disguise_the_sign_out() {
        let error = "unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, cf-ray: 0123456789abcdef-XXX, request id: req_0123456789abc429ef0123456789abcdef";
        assert_eq!(
            CodexAdapter.classify_failure(error),
            FailureKind::Unauthenticated
        );
    }

    /// Only the API's "no credentials at all" answer is a sign-out. Any other
    /// 401 — a tool's, an MCP server's — is not codex's own sign-in.
    #[test]
    fn a_401_that_is_not_codexs_own_missing_sign_in_is_transient() {
        let error =
            "process exited with exit status: 1; stderr tail: mcp server github: 401 Unauthorized";
        assert_eq!(CodexAdapter.classify_failure(error), FailureKind::Transient);
    }
}
