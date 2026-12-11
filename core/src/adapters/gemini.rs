use super::{asked_to_sign_in, Adapter, FailureKind, RunRequest};
use crate::event::{AgentEvent, Provider};
use tokio::process::Command;

/// The "Gemini" provider is reached through the **Antigravity CLI** (`agy`), not
/// the retired standalone `gemini` CLI (Google deprecated free-tier Gemini Code
/// Assist for it). `agy` is a multi-model gateway driven headlessly with
/// `agy -p <prompt> --model "<model>"`, where `<model>` is an Antigravity model
/// id (e.g. `gemini-4-argon-high`) or its display name ("Gemini 4 Argon
/// (High)") — run `agy models` to list both. Verified against agy 1.5.10.
///
/// `agy -p` prints a plain-text response by default, so there is no per-run
/// token accounting — the engine records a flagged estimate instead. (agy 1.5
/// also offers `--output-format json` with a real `usage` block; adopting it is
/// a tracked follow-up.) Worker (write) runs pass
/// `--dangerously-skip-permissions` so the agent applies file edits unattended.
pub struct GeminiAdapter;

/// What agy prints first when it has no saved sign-in, before it opens the
/// browser and waits 60 s for one (agy 1.5.14, recorded 2026-11-22).
const SIGN_IN_PROMPT: &str = "Authentication required. Please visit the URL to log in";

impl Adapter for GeminiAdapter {
    fn provider(&self) -> Provider {
        Provider::Gemini
    }

    fn cli_binary(&self) -> &'static str {
        "agy"
    }

    fn sign_in_prompts(&self) -> &'static [&'static str] {
        &[SIGN_IN_PROMPT]
    }

    fn classify_failure(&self, error: &str) -> FailureKind {
        let e = error.to_ascii_lowercase();
        // Checked first: the sign-in URL agy prints carries random tokens that
        // can spell any of the markers below.
        if asked_to_sign_in(self.cli_binary(), self.sign_in_prompts(), error) {
            return FailureKind::Unauthenticated;
        }
        // "invalid model selection … is not recognized as a known model" is what
        // agy 1.5 prints for a retired/unknown `--model` (see the recorded
        // fixture); the older phrasings are kept for earlier CLI versions.
        if e.contains("invalid model selection")
            || e.contains("not recognized as a known model")
            || e.contains("404")
            || e.contains("unknown model")
            || e.contains("not found")
        {
            FailureKind::ModelUnavailable
        } else if e.contains("resource_exhausted")
            || e.contains("429")
            || e.contains("quota")
            || e.contains("rate limit")
        {
            FailureKind::RateLimited
        } else {
            FailureKind::Transient
        }
    }

    fn build_command(&self, req: &RunRequest) -> Command {
        let mut cmd = Command::new(self.cli_binary());
        if req.prompt_fits_argv() {
            // `agy -p` runs a single prompt non-interactively and prints the answer.
            cmd.arg("-p").arg(&req.prompt);
        } else {
            // A prompt too long for the command line. agy has no plain "read
            // the prompt from stdin": `-p` always wants a value. Its stream
            // mode does read stdin — one NDJSON message per line, a turn for
            // each — and requires stream-json output with it; `-p ""` selects
            // print mode with no prompt of its own. See `stdin_input` for the
            // message and `parse_final` for the output. Verified against agy
            // 1.5.16 (2026-12-11).
            cmd.arg("--input-format")
                .arg("stream-json")
                .arg("--output-format")
                .arg("stream-json")
                .arg("-p")
                .arg("");
        }
        if let Some(model) = req.explicit_model() {
            cmd.arg("--model").arg(model);
        }
        // Worker (write:true): auto-approve the agent's file edits so it runs
        // unattended. Advisory roles (write:false) ask only for a verdict and
        // need no tool permissions. (`advisory` itself has no per-flag effect;
        // it's enforced by sessions::spawn's invariant check.)
        if req.write {
            cmd.arg("--dangerously-skip-permissions");
        }
        cmd.current_dir(&req.cwd);
        cmd
    }

    fn stdin_input(&self, req: &RunRequest) -> Option<String> {
        if req.prompt_fits_argv() {
            return None;
        }
        // The one message of agy's stream input: a user turn.
        let message = serde_json::json!({
            "event": "user",
            "message": { "role": "user", "content": req.prompt },
        });
        Some(format!("{message}\n"))
    }

    fn parse_final(&self, full_output: &str) -> Vec<AgentEvent> {
        let trimmed = full_output.trim();
        if trimmed.is_empty() {
            return vec![AgentEvent::Failed {
                error: "agy (antigravity) produced no output".into(),
            }];
        }
        // Stream mode (a prompt sent on stdin): the answer is the `response`
        // of the closing `result` event, not the raw output.
        if let Some(result) = stream_result(trimmed) {
            return result;
        }
        // `agy -p` emits a plain-text response (possibly with markdown). Consilium
        // captures the actual file changes separately via git diff, so the text is
        // just the worker's report / the advisory verdict.
        vec![
            AgentEvent::Message {
                text: trimmed.to_string(),
            },
            AgentEvent::Completed {
                result: Some(trimmed.to_string()),
            },
        ]
    }
}

/// The events for agy's stream-json output, or `None` when `output` is not
/// stream output at all (the plain text of an ordinary `agy -p`). Stream
/// output is one JSON object per line, each naming its `event`; the last
/// `result` event carries the whole answer and whether the turn succeeded.
fn stream_result(output: &str) -> Option<Vec<AgentEvent>> {
    let events: Vec<serde_json::Value> = output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .filter(|v| v["event"].is_string())
        .collect();
    // Plain text can hold a JSON line of its own; only output that opens with
    // an event is the stream.
    let first_line = output.lines().find(|line| !line.trim().is_empty())?;
    let opens_with_event = serde_json::from_str::<serde_json::Value>(first_line.trim())
        .is_ok_and(|v| v["event"].is_string());
    if !opens_with_event {
        return None;
    }
    let Some(result) = events.iter().rev().find(|v| v["event"] == "result") else {
        return Some(vec![AgentEvent::Failed {
            error: "agy (antigravity) ended its stream without a result".into(),
        }]);
    };
    let result = &result["result"];
    let response = result["response"].as_str().unwrap_or_default().trim();
    if result["status"] != "SUCCESS" || response.is_empty() {
        let error = match result["error"].as_str() {
            Some(error) if !error.is_empty() => error.to_string(),
            _ => "agy (antigravity) produced no answer".to_string(),
        };
        return Some(vec![AgentEvent::Failed { error }]);
    }
    Some(vec![
        AgentEvent::Message {
            text: response.to_string(),
        },
        AgentEvent::Completed {
            result: Some(response.to_string()),
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::FailureKind;
    use crate::event::AgentEvent;

    fn command_args(advisory: bool, write: bool) -> Vec<String> {
        let req = RunRequest {
            prompt: "hi".into(),
            model: Some("Gemini 3.1 Pro (High)".into()),
            cwd: std::env::temp_dir(),
            advisory,
            write,
        };
        GeminiAdapter
            .build_command(&req)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn build_command_uses_agy_print_and_model() {
        let args = command_args(false, false);
        assert!(args.contains(&"-p".to_string()));
        assert!(args
            .windows(2)
            .any(|w| w == ["--model", "Gemini 3.1 Pro (High)"]));
        // Advisory: no write/permission flags, and no stale gemini-CLI flags.
        assert!(!args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!args.contains(&"--output-format".to_string()));
    }

    #[test]
    fn write_run_auto_approves_edits() {
        let args = command_args(false, true);
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn plain_text_output_becomes_message_and_completed() {
        let events = GeminiAdapter.parse_final("the answer\n");
        assert!(matches!(&events[0], AgentEvent::Message { text } if text == "the answer"));
        assert!(matches!(
            events.last().unwrap(),
            AgentEvent::Completed { result: Some(r) } if r == "the answer"
        ));
    }

    #[test]
    fn empty_output_yields_failed() {
        let events = GeminiAdapter.parse_final("   \n");
        assert!(matches!(&events[0], AgentEvent::Failed { .. }));
    }

    #[test]
    fn classifies_model_unavailable() {
        assert_eq!(
            GeminiAdapter.classify_failure("error: unknown model 'x'"),
            FailureKind::ModelUnavailable
        );
    }

    /// Real agy 1.5 stderr for a model name it no longer knows (recorded
    /// 2026-11-17, when "Gemini 3.1 Pro (High)" had been retired). It must mark
    /// the model dead so the ladder moves on instead of retrying a dead name.
    #[test]
    fn classifies_recorded_unknown_model_error_as_unavailable() {
        let stderr = include_str!("../../tests/fixtures/gemini/recorded/unknown_model.stderr.txt");
        let error = format!("process exited with exit status: 1; stderr tail: {stderr}");
        assert_eq!(
            GeminiAdapter.classify_failure(&error),
            FailureKind::ModelUnavailable
        );
    }

    #[test]
    fn classifies_rate_limit() {
        assert_eq!(
            GeminiAdapter.classify_failure("Error: RESOURCE_EXHAUSTED (429)"),
            FailureKind::RateLimited
        );
    }

    #[test]
    fn unknown_error_is_transient() {
        assert_eq!(
            GeminiAdapter.classify_failure("some unexpected failure"),
            FailureKind::Transient
        );
    }

    /// Real agy 1.5.14 stderr with no saved sign-in (recorded 2026-11-22
    /// against an empty home folder; the sign-in URL is shortened). agy opens
    /// the browser and waits 60 s — neither a retry nor another agy model can
    /// succeed.
    const SIGNED_OUT_STDERR: &str = "Authentication required. Please visit the URL to log in:\n  https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge=CHALLENGE&state=STATE\n\nWaiting for authentication (timeout 60s)...\nOr, paste the authorization code here and press Enter:\n\nError: authentication failed or timed out\n";

    #[test]
    fn agys_sign_in_prompt_is_what_a_signed_out_agy_prints_first() {
        assert!(GeminiAdapter
            .sign_in_prompts()
            .iter()
            .any(|prompt| SIGNED_OUT_STDERR.starts_with(prompt)));
    }

    #[test]
    fn classifies_a_signed_out_agy_as_unauthenticated() {
        let error = format!("process exited with exit status: 1; stderr tail: {SIGNED_OUT_STDERR}");
        assert_eq!(
            GeminiAdapter.classify_failure(&error),
            FailureKind::Unauthenticated
        );
    }

    /// The sign-in URL carries random tokens. One that happens to spell "404"
    /// or "429" must not turn a sign-out into a dead model or a rate limit.
    #[test]
    fn a_sign_in_url_cannot_disguise_the_sign_out() {
        for noise in ["404", "429", "quota"] {
            let stderr = SIGNED_OUT_STDERR.replace("STATE", noise);
            let error = format!("process exited with exit status: 1; stderr tail: {stderr}");
            assert_eq!(
                GeminiAdapter.classify_failure(&error),
                FailureKind::Unauthenticated,
                "{noise}"
            );
        }
    }

    /// agy's own words further on in stderr are something a working agy
    /// logged — a worker editing this very file, say — not a sign-out.
    #[test]
    fn agys_prompt_quoted_later_in_stderr_is_no_sign_out() {
        let error = format!(
            "process exited with exit status: 1; stderr tail: edited gemini.rs\n{SIGNED_OUT_STDERR}"
        );
        assert_eq!(
            GeminiAdapter.classify_failure(&error),
            FailureKind::Transient
        );
    }

    /// Real agy 1.5.16 stream output for a prompt sent on stdin (recorded
    /// 2026-12-11; the tool list of the `init` event is shortened).
    const STREAM_OUTPUT: &str = r#"{"event":"init","conversation_id":"b07dd117","init":{"cwd":"/tmp","tools":["ask_permission"]}}
{"event":"step_update","step_update":{"conversation_id":"b07dd117","step_index":0,"state":"DONE","step_type":"user_input"}}
{"event":"step_update","step_update":{"conversation_id":"b07dd117","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"PONG\n","duration_seconds":1.72}}
{"event":"result","result":{"conversation_id":"b07dd117","status":"SUCCESS","response":"PONG\n","duration_seconds":1.75,"num_turns":1,"usage":{"input_tokens":2063,"output_tokens":25,"thinking_tokens":22,"cache_read_tokens":7894,"total_tokens":2088}}}
"#;

    /// Real agy 1.5.16 stream output for a turn that failed (same recording).
    const STREAM_ERROR: &str = r#"{"event":"init","conversation_id":"2e3741f9","init":{"cwd":"/tmp","tools":[]}}
{"event":"result","result":{"conversation_id":"2e3741f9","status":"ERROR","response":"","error":"stream input \"user\" message is missing the \"message\" field","duration_seconds":0,"num_turns":0,"finished_reason":"error"}}
"#;

    #[test]
    fn stream_output_yields_the_response_of_its_result() {
        let events = GeminiAdapter.parse_final(STREAM_OUTPUT);
        assert!(matches!(&events[0], AgentEvent::Message { text } if text == "PONG"));
        assert!(matches!(
            events.last().unwrap(),
            AgentEvent::Completed { result: Some(r) } if r == "PONG"
        ));
    }

    #[test]
    fn a_failed_stream_turn_reports_agys_own_error() {
        let events = GeminiAdapter.parse_final(STREAM_ERROR);
        assert!(matches!(
            &events[0],
            AgentEvent::Failed { error } if error.contains("missing the \"message\" field")
        ));
    }

    #[test]
    fn a_stream_cut_off_before_its_result_is_a_failure() {
        let cut = STREAM_OUTPUT.lines().next().unwrap();
        let events = GeminiAdapter.parse_final(cut);
        assert!(matches!(&events[0], AgentEvent::Failed { .. }));
    }

    /// An ordinary answer that quotes JSON — even an event — is still text.
    #[test]
    fn plain_text_that_holds_json_stays_plain_text() {
        let text = "Here is the line:\n{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"no\"}}";
        let events = GeminiAdapter.parse_final(text);
        assert!(matches!(
            events.last().unwrap(),
            AgentEvent::Completed { result: Some(r) } if r == text
        ));
    }

    #[test]
    fn a_long_prompt_switches_agy_to_stream_mode() {
        let req = RunRequest {
            prompt: "x".repeat(crate::adapters::MAX_ARG_PROMPT_BYTES + 1),
            model: Some("gemini-4-neon-high".into()),
            cwd: std::env::temp_dir(),
            advisory: false,
            write: true,
        };
        let args: Vec<String> = GeminiAdapter
            .build_command(&req)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .windows(2)
            .any(|w| w == ["--input-format", "stream-json"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--output-format", "stream-json"]));
        assert!(args.windows(2).any(|w| w == ["-p", ""]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--model", "gemini-4-neon-high"]));
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
    }
}
