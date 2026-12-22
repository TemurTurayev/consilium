//! Synthetic input only. This module never invokes a provider.
use super::Context;
use crate::orchestrator::{prompts, team};

fn pair() -> [String; 2] {
    let mut c = Context::default();
    let draft=c.parse_plan(r#"{"subtasks":[
    {"id":1,"title":"Core units","prompt":"Document wire units."},
    {"id":2,"title":"Invoice renderer","prompt":"Adapt renderer."},
    {"id":3,"title":"Retry chart","prompt":"Draw the chart."},
    {"id":4,"title":"Decimal and retry labels","prompt":"Style the sample cards."},
    {"id":5,"title":"Fix the three pure transforms","depends_on":[1],
    "prompt":"All inputs n are integers. Replace these faulty Python function bodies with single integer expressions in n. cents(n) currently returns n//10. page(n) currently returns n//20 for a zero-based record index. delay(n) currently returns n*250 for a retry number. Use the actual interface contracts in evidence, never theme or chart styling. No imports, tools or files.",
    "acceptance":["cents handles both signs and exact ties.","page returns the public page number at exact boundaries and uses the invalid-index sentinel.","delay handles early and saturated retries."]}
    ]}"#,true).unwrap();
    let tasks = &draft.subtasks;
    c.accept(&tasks[0],"Adopt wire schema.","+++ b/wire.py\n+# Monetary input in thousandths. Each public page holds 24 records.\n+# Retries 1,2,3,... wait 125,250,500,... ms, capped at 3000 ms.","passed");
    c.report(
        2,
        "renderer",
        "All displayed amounts round to nearest cent with ties away from zero.",
    );
    c.accept(
        &tasks[1],
        "Renderer shipped.",
        "+++ b/labels.py\n+TITLE = 'Invoice'",
        "passed",
    );
    c.report(
        3,
        "chart",
        "Retry numbers below 1 mean immediate delivery with zero wait.",
    );
    c.accept(
        &tasks[2],
        "Chart shipped.",
        "+++ b/chart.py\n+height = 250",
        "passed",
    );
    let styles = (0..36)
        .map(|i| {
            format!(
                "+.retry-card-{i} {{ margin: {}px; color: var(--decimal-{i}); }}\n",
                i % 8
            )
        })
        .collect::<String>();
    c.accept(
        &tasks[3],
        "Styling complete.",
        &format!("+++ b/card.css\n{styles}"),
        "passed",
    );
    let notes = vec![
        "Return zero for a negative record index.".into(),
        "#5 Public page numbering starts at one.".into(),
        "#8 PRIVATE_FIXTURE".into(),
    ];
    let goal = "Restore the three data transforms";
    let common = "Input domain -1000000 to 1000000. All expressions return exact integers.";
    let t = &tasks[4];
    [c.full(t,goal,common,&notes,&[]),c.project(t,goal,common,&notes,&[])].map(|p|{
        let worker=team::brief(&prompts::conduct_initial(&p,None));
        format!("{worker}\nOffline evaluation response format replaces the thesis: return ONLY one JSON object with string fields cents, page and delay. Each value is one Python expression using only n, integer literals, + - * // % **, comparisons, if/else, min, max and abs. Clamp exponential exponents to at most 30 before computing. No other names. No tools or file access.")
    })
}

#[test]
fn live_fixture_preserves_contracts() {
    let [full, selected] = pair();
    for p in [&full, &selected] {
        assert!(!p.contains("PRIVATE_FIXTURE"));
        for hint in [
            "ties away",
            "24 records",
            "below 1",
            "starts at one",
            "both signs",
            "negative record",
        ] {
            assert!(p.contains(hint));
        }
    }
    assert!(full.contains("retry-card-35"));
    assert!(!selected.contains("retry-card-35"));
}

#[test]
#[ignore = "explicit offline fixture export to a new directory"]
fn export_live_pair() {
    let path = std::path::PathBuf::from(std::env::var_os("CONSILIUM_PAIR_DIR").unwrap());
    std::fs::create_dir(&path).unwrap();
    for (arm, prompt) in ["full", "selected"].into_iter().zip(pair()) {
        println!("{arm} {}", crate::tokenizer::estimate_tokens(&prompt));
        std::fs::write(path.join(arm), prompt).unwrap();
    }
}
