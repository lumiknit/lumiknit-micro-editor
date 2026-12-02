use super::plain_markdown;

#[test]
fn markdown_drops_fences_and_markers() {
    let text = "# Title\n```rust\nfn main() {}\n```\nSee **this** and `that`.";
    assert_eq!(
        plain_markdown(text),
        "Title\nfn main() {}\nSee this and that."
    );
}
