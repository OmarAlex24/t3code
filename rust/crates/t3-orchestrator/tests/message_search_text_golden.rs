//! The message search text goldens: what a message's `search_text` column holds.
//!
//! `golden/orchestration/message_search_text.json` records `readableSearchText(input)` from
//! `apps/server/src/orchestration-v2/messageSearchIndex.ts`: the message's text as it reads, or
//! `null` when that is the stored text and the index stores nothing extra.

use t3_orchestrator::projections::readable_search_text;

#[test]
fn search_text_cases_match_the_fixture() {
    let fixture = t3_parity_harness::load_golden_json("orchestration/message_search_text.json");
    let cases = fixture["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("the fixture has no cases: {fixture}"));
    assert!(
        !cases.is_empty(),
        "the fixture must carry cases, got {:?}",
        fixture["cases"]
    );
    for case in cases {
        let input = case["input"]
            .as_str()
            .unwrap_or_else(|| panic!("case has no string input: {case}"));
        let expected = case["expected"].as_str();
        let actual = readable_search_text(input);
        assert_eq!(
            actual.as_deref(),
            expected,
            "search text for input {input:?} (fixture case): expected {expected:?}"
        );
    }
}
