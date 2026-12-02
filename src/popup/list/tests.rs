use super::*;

#[test]
fn fuzzy_match_needs_the_characters_in_order() {
    let query: Vec<char> = "ab".chars().collect();
    assert_eq!(fuzzy_score("ab", &query), Some(2));
    assert_eq!(fuzzy_score("ba", &query), None);
    assert_eq!(fuzzy_score("xyz", &query), None);
    assert_eq!(fuzzy_score("anything", &[]), Some(0));
}

#[test]
fn rank_drops_non_matches_and_keeps_ties_in_input_order() {
    let ranked = rank(["bb", "a", "cc", "dd", "e"], |s| {
        (*s != "dd").then_some(s.len())
    });
    assert_eq!(ranked, ["a", "e", "bb", "cc"]);
}
