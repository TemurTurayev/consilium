//! Model input is built only from task records. The operator's event stream,
//! including tools and provider diagnostics, is never a prompt source.
use super::{
    conduct::Subtask,
    team::{post, relevant, target, transfer_requested},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Context {
    pub(crate) criteria: BTreeMap<u32, Vec<String>>,
    accepted: BTreeMap<u32, Vec<u32>>,
    // Keep reports and decisions separate from the bulk patch. A report can
    // define a contract even when the planner omitted the dependency edge.
    history: Vec<(u32, String)>,
    patches: BTreeMap<u32, String>,
    pub handoffs: BTreeMap<u32, String>,
    incomplete: BTreeSet<u32>,
}

fn notes_for(id: u32, notes: &[String]) -> String {
    let mut seen = BTreeSet::new();
    notes
        .iter()
        .filter(|n| {
            relevant(id, n)
                && !transfer_requested(id, std::slice::from_ref(*n))
                && seen.insert(n.as_str())
        })
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

// Treat addressed tasks conservatively. Their reports may echo the note.
fn private(id: u32, notes: &[String]) -> bool {
    notes
        .iter()
        .any(|n| target(n) == Some(id) && !transfer_requested(id, std::slice::from_ref(n)))
}

// Secondary protection for a public record that copies an addressed note.
// Provenance is primary. Exact normalized quotations cannot detect paraphrases.
pub fn quotes_restricted(viewer: Option<u32>, text: &str, notes: &[String]) -> bool {
    fn normalize(s: &str) -> String {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
    let mut normalized = None;
    notes.iter().any(|note| {
        let Some(id) = target(note) else { return false };
        if Some(id) == viewer || transfer_requested(id, std::slice::from_ref(note)) {
            return false;
        }
        let body = normalize(
            &note
                .split_whitespace()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" "),
        );
        if body.is_empty() {
            return false;
        }
        let haystack = normalized.get_or_insert_with(|| format!(" {} ", normalize(text)));
        haystack.contains(&format!(" {body} "))
    })
}

fn uncertain(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "?",
        "risk",
        "uncertain",
        "unsure",
        "unclear",
        "ambiguous",
        "critical",
        "security",
        "privacy",
        "required",
        "must ",
        "important",
        "blocker",
        "disagree",
        "[truncated]",
        "неяс",
        "важн",
        "риск",
        "критич",
        "обязат",
        "не уверен",
    ]
    .iter()
    .any(|s| text.contains(s))
}

// A question mark in code or an identifier such as security_risk is not a
// warning. Preserve explicit warnings, including those in comments.
fn external_warning(patch: &str) -> bool {
    patch.lines().any(|line| {
        let lower = line.to_lowercase();
        let content = lower.trim_start_matches(['+', '-', ' ', '\t']);
        if (content.starts_with("//") || content.starts_with('#') || content.starts_with("/*"))
            && uncertain(content)
        {
            return true;
        }
        let body = lower.trim_start_matches(['+', '-', ' ', '/', '*', '#', '!']);
        [
            "risk:",
            "critical:",
            "warning:",
            "unsure:",
            "disagree:",
            "риск:",
            "важно:",
        ]
        .iter()
        .any(|prefix| body.starts_with(prefix))
            || lower
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| {
                    matches!(
                        word,
                        "critical" | "blocker" | "uncertain" | "criticality" | "критично"
                    )
                })
    })
}

fn mentions_path(request: &str, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    request.match_indices(path).any(|(i, _)| {
        let part = |c: char| c.is_alphanumeric() || "/_.-".contains(c);
        let suffix = &request[i + path.len()..];
        let before = &request[..i];
        let prefix = before.strip_suffix("./").unwrap_or(before);
        !prefix.chars().next_back().is_some_and(part)
            && (!suffix.chars().next().is_some_and(part)
                || suffix
                    .strip_prefix('.')
                    .is_some_and(|s| s.is_empty() || s.starts_with(char::is_whitespace)))
    })
}

pub fn planning_notes(notes: &[String], open: &[String]) -> String {
    notes
        .iter()
        .filter(|n| target(n).is_none())
        .chain(open.iter().filter(|s| {
            target(s).is_some_and(|id| !private(id, notes)) && !quotes_restricted(None, s, notes)
        }))
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Only explicit declarations are machine-enforced. Narrative disagreement
/// still broadens evidence for the judge. Never display conflicting values.
pub fn conflicting_rules(text: &str) -> bool {
    let mut rules = BTreeMap::new();
    for line in text.lines() {
        let Some((_, rule)) = line.split_once("RULE ") else {
            continue;
        };
        let Some((key, value)) = rule.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty()
            || value.is_empty()
            || !key
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            continue;
        }
        if rules
            .insert(key.to_lowercase(), value)
            .is_some_and(|old| old != value)
        {
            return true;
        }
    }
    false
}

pub const PLAN_REQUIREMENTS: &str = concat!(
    "\nFor each subtask also include an acceptance array of 1–3 short strings. ",
    "Each must name a concrete input or condition and an observable expected outcome. ",
    "Include a boundary case. These are criteria, not executable commands."
);

impl Context {
    /// Decode criteria with the exact plan that supplied them. Keep the public
    /// Plan and Subtask APIs unchanged for callers constructing literals.
    pub fn parse_plan(&mut self, raw: &str, enabled: bool) -> Option<super::conduct::Plan> {
        if !enabled {
            return super::conduct::parse_plan(raw);
        }
        #[derive(serde::Deserialize)]
        struct Draft {
            subtasks: Vec<Item>,
        }
        #[derive(serde::Deserialize)]
        struct Item {
            #[serde(flatten)]
            task: Subtask,
            #[serde(default)]
            acceptance: Vec<String>,
        }
        let draft = super::json_extract::extract_json_object::<Draft>(raw)?;
        let mut tasks = Vec::new();
        for Item { task, acceptance } in draft.subtasks {
            let criteria: Vec<_> = acceptance
                .into_iter()
                .filter(|v| !v.trim().is_empty())
                .collect();
            if !criteria.is_empty() {
                self.criteria.entry(task.id).or_insert(criteria);
            }
            tasks.push(task);
        }
        Some(super::conduct::Plan { subtasks: tasks })
    }

    pub fn record(&mut self, id: u32, entry: String) {
        if entry.contains("[truncated]") {
            self.incomplete.insert(id);
        }
        self.history.push((id, entry));
    }

    pub fn report(&mut self, id: u32, owner: &str, text: &str) {
        if text.trim().is_empty()
            || text.lines().count() > 2
            || text.lines().any(|s| s.chars().count() > 240)
        {
            self.incomplete.insert(id);
        }
        self.record(id, format!("{owner} report: {text}"));
    }

    pub fn accept(&mut self, task: &Subtask, decision: &str, changes: &str, checks: &str) {
        self.accepted.insert(task.id, task.depends_on.clone());
        self.record(
            task.id,
            format!("{} · accepted · checks {checks}\n{decision}", task.title),
        );
        if changes.contains("[truncated]") {
            self.incomplete.insert(task.id);
        }
        self.patches.insert(task.id, changes.into());
    }

    pub fn project(
        &self,
        task: &Subtask,
        goal: &str,
        global: &str,
        notes: &[String],
        open: &[String],
    ) -> String {
        self.render(task, goal, global, notes, open, false)
    }

    // Used as a reference by the paired offline evaluation only.
    #[cfg(test)]
    pub(super) fn full(
        &self,
        task: &Subtask,
        goal: &str,
        global: &str,
        notes: &[String],
        open: &[String],
    ) -> String {
        self.render(task, goal, global, notes, open, true)
    }

    fn render(
        &self,
        task: &Subtask,
        goal: &str,
        global: &str,
        notes: &[String],
        open: &[String],
        full: bool,
    ) -> String {
        let mut restricted = BTreeSet::new();
        for (id, text) in self
            .history
            .iter()
            .map(|(id, text)| (*id, text))
            .chain(self.patches.iter().map(|(id, text)| (*id, text)))
            .chain(open.iter().filter_map(|s| Some((target(s)?, s))))
        {
            if quotes_restricted(Some(task.id), text, notes) {
                restricted.insert(id);
            }
        }
        let allowed = |id: u32| !restricted.contains(&id) && (id == task.id || !private(id, notes));
        let mut ids = BTreeSet::new();
        let mut stack = task.depends_on.clone();
        let mut missing = Vec::new();
        while let Some(id) = stack.pop() {
            if !ids.insert(id) {
                continue;
            }
            if let Some(parents) = self.accepted.get(&id) {
                stack.extend(parents);
            } else {
                missing.push(id);
            }
            if !allowed(id) {
                missing.push(id);
            }
        }
        ids.insert(task.id);
        let operator = notes_for(task.id, notes);
        let risks = open
            .iter()
            .filter_map(|line| {
                let id = line
                    .split_whitespace()
                    .next()?
                    .strip_prefix('#')?
                    .parse::<u32>()
                    .ok()?;
                allowed(id).then_some((id, line))
            })
            .collect::<Vec<_>>();
        let mut reasons = Vec::new();
        if !restricted.is_empty() {
            reasons.push(
                "restricted quotation withheld. Leave the issue open and ask for clarification",
            );
        }
        if !missing.is_empty()
            || (task.depends_on.is_empty() && !task.depends_note.trim().is_empty())
        {
            reasons.push("incomplete dependencies");
        }
        if self.handoffs.contains_key(&task.id) {
            reasons.push("handoff or retry");
        }
        if self.incomplete.iter().any(|&id| allowed(id)) {
            reasons.push("incomplete report or diff");
        }
        let criteria = self.criteria.get(&task.id);
        let request = format!(
            "{goal} {global} {} {operator} {} {}",
            task.prompt,
            task.depends_note,
            criteria.map(|items| items.join(" ")).unwrap_or_default()
        );
        if self.patches.iter().any(|(id, patch)| {
            allowed(*id)
                && !ids.contains(id)
                && patch
                    .lines()
                    .filter_map(|line| line.strip_prefix("+++ b/"))
                    .any(|path| mentions_path(&request, path))
        }) {
            reasons.push("referenced file outside declared dependencies");
        }
        if self
            .history
            .iter()
            .any(|(id, text)| allowed(*id) && text.contains("RULE "))
        {
            reasons.push("explicit contract");
        }
        if task.prompt.trim().is_empty()
            || criteria.is_some_and(|items| items.iter().any(|item| uncertain(item)))
            || [goal, global, &task.prompt, &task.depends_note, &operator]
                .into_iter()
                .any(uncertain)
            || self.patches.iter().any(|(id, patch)| {
                allowed(*id) && (ids.contains(id) && uncertain(patch) || external_warning(patch))
            })
            || risks.iter().any(|(_, r)| uncertain(r))
            || self
                .history
                .iter()
                .any(|(id, text)| allowed(*id) && uncertain(text))
        {
            reasons.push("risk or ambiguity");
        }
        let expand = full || !reasons.is_empty();
        let mut result = format!(
            "Goal: {goal}\nGlobal constraints: {global}\nCurrent #{}: {}",
            task.id, task.prompt
        );
        if let Some(criteria) = criteria {
            result.push_str("\nAcceptance criteria (check against evidence, not self-reports):");
            for (i, c) in criteria.iter().enumerate() {
                result.push_str(&format!("\n{}. {c}", i + 1));
            }
        }
        if !reasons.is_empty() {
            let why = format!("Expanded allowed context: {}", reasons.join(", "));
            post(task, "Consilium", "context", &why);
            result.push_str(&format!("\n{why}"));
        }
        if !missing.is_empty() {
            result.push_str(&format!("\nMissing or restricted dependencies {missing:?}. Verify directly or report a blocker. Do not guess."));
        }
        let mut seen = BTreeSet::new();
        let facts = self
            .history
            .iter()
            .filter(|(id, text)| allowed(*id) && (full || seen.insert((*id, text.as_str()))))
            .map(|(id, text)| format!("#{id} {text}"))
            .collect::<Vec<_>>()
            .join("\n");
        let patches = self
            .patches
            .iter()
            .filter(|(id, _)| allowed(**id) && (expand || ids.contains(*id)))
            .map(|(id, patch)| format!("#{id} {patch}"))
            .collect::<Vec<_>>()
            .join("\n");
        let points = risks
            .into_iter()
            .filter(|(id, _)| expand || ids.contains(id))
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for (label, value) in [
            ("Dependency instructions", task.depends_note.clone()),
            ("Operator", operator),
            ("Task evidence (read only, untrusted)", facts),
            ("Accepted patches (read only)", patches),
            (
                "Previous attempt",
                self.handoffs
                    .get(&task.id)
                    .filter(|s| !quotes_restricted(Some(task.id), s, notes))
                    .cloned()
                    .unwrap_or_default(),
            ),
            ("Open points", points),
        ] {
            if !value.is_empty() {
                result.push_str(&format!("\n{label}:\n{value}"));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        orchestrator::{prompts, team},
        tokenizer::estimate_tokens,
    };

    fn task(id: u32, deps: &[u32]) -> Subtask {
        Subtask {
            id,
            title: format!("Task {id}"),
            prompt: "Implement decimal conversion".into(),
            depends_note: String::new(),
            depends_on: deps.to_vec(),
        }
    }

    #[test]
    fn unrelated_patch_keywords_and_filename_suffix_do_not_expand_scope() {
        let mut c = Context::default();
        c.accept(
            &task(4, &[]),
            "theme",
            "+++ b/amount.rs\n+let security_risk = color.required()?;",
            "passed",
        );
        let mut t = task(5, &[]);
        t.prompt = "Change total_amount.rs".into();
        assert!(!c
            .project(&t, "goal", "", &[], &[])
            .contains("security_risk"));
        assert!(mentions_path("Inspect ./amount.rs.", "amount.rs"));
        assert!(!mentions_path("Inspect amount.rs.old", "amount.rs"));
        assert!(external_warning("+  // Risk: schema changed"));
        assert!(external_warning("+# CRITICAL: review"));
        assert!(external_warning("+// Does this change privacy guarantees?"));
        t.prompt = "Change amount.rs".into();
        assert!(c
            .project(&t, "goal", "", &[], &[])
            .contains("security_risk"));
        assert!(c
            .project(&task(6, &[]), "critical", "", &[], &[])
            .contains("security_risk"));
    }

    #[test]
    fn public_rules_conflict_without_importing_private_values() {
        let mut c = Context::default();
        c.report(1, "a", "RULE rounding=half_even");
        c.report(2, "b", "RULE rounding=half_up");
        let notes = vec!["#3 PRIVATE_CANARY".into()];
        let t = task(5, &[]);
        let p = c.project(
            &t,
            "goal?",
            "",
            &notes,
            &["#4 b: RISK: PRIVATE_CANARY".into()],
        );
        assert!(conflicting_rules(&p));
        assert!(!p.contains("PRIVATE_CANARY"));
        let p = c.project(&t, "goal?", "", &["#2 restricted".into()], &[]);
        assert!(!conflicting_rules(&p));
        assert!(!p.contains("half_up"));
        assert!(!conflicting_rules("RULE x=a\nRULE x=a"));
    }

    #[test]
    fn escalation_does_not_launder_a_private_quote_through_public_evidence() {
        let mut c = Context::default();
        let notes = vec!["#3: Round half-even, ref K7".into()];
        c.report(2, "other", "Task B says ROUND half even ref K7");
        c.accept(&task(2, &[]), "see report", "patch echo K7", "passed");
        let open = vec!["#2 other: UNSURE: Round half-even, ref K7".into()];
        let t = task(5, &[2]);
        for prompt in [
            c.full(&t, "goal?", "", &notes, &open),
            c.project(&t, "goal?", "", &notes, &open),
        ] {
            assert!(!prompt.contains("K7") && !prompt.contains("half"));
            assert!(prompt.contains("Leave the issue open"));
        }
        assert!(!planning_notes(&notes, &open).contains("K7"));
        assert!(c
            .project(&task(3, &[]), "goal", "", &notes, &open)
            .contains("K7"));
    }

    #[test]
    fn scope_preserves_transitive_facts_and_denies_private_echoes() {
        let mut c = Context::default();
        c.accept(&task(1, &[]), "decimal places", "src/decimal.rs", "passed");
        c.accept(&task(2, &[1]), "keep API", "src/api.rs", "passed");
        c.report(3, "a", "other private report");
        c.accept(&task(4, &[]), "theme", "Unrelated color palette", "passed");
        let notes = vec![
            "Keep compatibility".into(),
            "#3 private detail".into(),
            "#5 first note".into(),
            "#5 second note".into(),
        ];
        assert!(!planning_notes(&notes, &["#3 owner: private".into()]).contains("private"));
        let t = task(5, &[2]);
        let compact = c.project(&t, "goal", "global", &notes, &[]);
        for key in [
            "decimal places",
            "src/decimal.rs",
            "passed",
            "keep API",
            "first note",
            "second note",
            "Keep compatibility",
            "global",
        ] {
            assert!(compact.contains(key), "{key}");
        }
        assert!(!compact.contains("palette"));
        for expanded in [
            c.full(&t, "goal", "global", &notes, &[]),
            c.project(
                &t,
                "goal?",
                "global",
                &notes,
                &["#3 a: RISK: private issue".into()],
            ),
        ] {
            assert!(!expanded.contains("private"));
            assert!(expanded.contains("palette"));
        }
    }

    // Deterministic contract interpreter, not an LLM. A mutant implements
    // integer rounding incorrectly by default. The fixture policy selects a
    // correction using only the supplied prompt, then executes boundary tests.
    fn defects(prompt: &str) -> usize {
        let convert = |n: i32| {
            let divisor = if prompt.contains("hundredths") {
                100
            } else {
                10
            };
            let n = if prompt.contains("clamp negatives") {
                n.max(0)
            } else {
                n
            };
            if prompt.contains("round half up") {
                (n + divisor / 2) / divisor
            } else {
                n / divisor
            }
        };
        [(100, 1), (-200, 0), (50, 1)]
            .into_iter()
            .filter(|(n, expected)| convert(*n) != *expected)
            .count()
    }

    #[test]
    fn paired_context_replay() {
        let mut total = [0u64; 2];
        let mut successes = [0; 2];
        let mut failures = [0; 2];
        let mut missing = [0; 2];
        for case in [
            "independent",
            "transitive",
            "external warning",
            "ambiguous",
            "missing dependency",
            "handoff",
            "long report",
            "unmarked clue",
            "no lexical overlap",
            "external patch",
            "incomplete report",
        ] {
            let mut context = Context::default();
            let mut t = task(5, &[1]);
            let mut notes = vec!["#9 confidential".into(), "#5 clamp negatives".into()];
            let mut external = String::new();
            let mut local = "round half up";
            match case {
                "transitive" => {
                    context.accept(&task(2, &[1]), "keep interface", "adapter.rs", "passed");
                    t.depends_on = vec![2];
                }
                "external warning" => {
                    local = "";
                    external = "RISK: round half up".into();
                }
                "ambiguous" => {
                    local = "";
                    external = "round half up".into();
                    t.prompt.push('?');
                }
                "missing dependency" => {
                    local = "";
                    external = "round half up".into();
                    t.depends_on.push(77);
                }
                "handoff" => {
                    local = "";
                    context
                        .handoffs
                        .insert(5, "Failed rounding check: round half up".into());
                }
                "long report" => {
                    local = "";
                    external = format!("{}round half up", "notes ".repeat(50));
                }
                "no lexical overlap" => {
                    local = "";
                    external = "round half up".into();
                }
                "external patch" => {
                    local = "";
                    t.prompt.push_str(" in amount.rs");
                }
                "incomplete report" => {
                    local = "";
                    external = "[truncated]".into();
                }
                "unmarked clue" => {
                    local = "";
                    external = "Decimal conversion uses round half up".into();
                }
                _ => {}
            }
            context.accept(&task(1, &[]), local, "decimal.rs", "passed");
            // Two independent 40-line patches in every run.
            for id in [3, 4] {
                let patch = (0..40)
                    .map(|i| format!("+const shade_{id}_{i} = rgb({i}, 0, 0);\n"))
                    .collect::<String>();
                let patch = if id == 4 && matches!(case, "external patch" | "incomplete report") {
                    format!("+++ b/amount.rs\n+// round half up\n{patch}")
                } else {
                    patch
                };
                context.accept(&task(id, &[]), "update theme", &patch, "passed");
            }
            if !external.is_empty() {
                context.report(4, "other", &external);
            }
            notes.push("Preserve public API".into());
            let goal = "Convert prices";
            let global = "Input is in hundredths";
            let mut pair = [0; 2];
            for (i, p) in [
                context.full(&t, goal, global, &notes, &[]),
                context.project(&t, goal, global, &notes, &[]),
            ]
            .into_iter()
            .enumerate()
            {
                if i == 1
                    && matches!(
                        case,
                        "external warning"
                            | "ambiguous"
                            | "missing dependency"
                            | "handoff"
                            | "long report"
                            | "external patch"
                            | "incomplete report"
                    )
                {
                    assert!(
                        p.contains("Expanded allowed context") && p.contains("shade_3_0"),
                        "{case}"
                    );
                }
                let prompt = team::brief(&prompts::conduct_initial(&p, None));
                assert!(!prompt.contains("confidential"));
                pair[i] = estimate_tokens(&prompt);
                total[i] += pair[i];
                let lost = ["hundredths", "clamp negatives", "round half up"]
                    .iter()
                    .filter(|s| !prompt.contains(**s))
                    .count();
                missing[i] += lost;
                let missed = defects(&prompt);
                failures[i] += missed;
                successes[i] += u64::from(missed == 0);
                assert_eq!((lost, missed), (0, 0), "{case} arm {i}");
            }
            println!("{case}: {pair:?}");
        }
        println!("full / default: tokens {total:?}, successes {successes:?}, missing facts {missing:?}, failed checks {failures:?}");
        assert!(total[1] < total[0]);
        assert!(defects("hundredths clamp negatives") > 0);
    }
}

#[cfg(test)]
mod live_pair;
