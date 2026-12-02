use super::*;

#[test]
fn shrink_returns_to_the_selection_before_the_last_expand() {
    let mut app = App::for_tests(Vec::new());
    app.paste("abc def");
    let before = vec![Selection::cursor(1)];
    let expanded = vec![Selection { anchor: 0, head: 3 }];
    app.buffer_mut().set_selections(expanded.clone());
    app.expand_stack.push((expanded, before.clone()));
    app.smart_shrink().unwrap();
    assert_eq!(app.buffer().selections(), &before[..]);
    // The stack is empty now, so a second shrink has nothing to undo.
    assert!(app.smart_shrink().is_err());
}

#[test]
fn shrink_does_nothing_once_the_selection_has_moved_on() {
    let mut app = App::for_tests(Vec::new());
    app.paste("abc def");
    app.expand_stack.push((
        vec![Selection { anchor: 0, head: 3 }],
        vec![Selection::cursor(1)],
    ));
    app.buffer_mut().set_selections(vec![Selection::cursor(5)]);
    assert!(app.smart_shrink().is_err());
    assert_eq!(app.buffer().selections(), [Selection::cursor(5)]);
}
