use super::*;
use crate::buffer::Selection;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.key(KeyEvent::new(code, modifiers));
}

#[test]
fn ctrl_k_then_a_character_selects_the_object_and_esc_cancels() {
    let mut app = App::for_tests(vec![]);
    app.paste("f(a, (b))");
    app.set_cursor(6);
    press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('i'), KeyModifiers::NONE);
    assert!(matches!(app.popup, Some(Popup::Keys(_))));
    press(&mut app, KeyCode::Char('('), KeyModifiers::NONE);
    assert_eq!(
        app.buffer().selections(),
        [Selection { anchor: 6, head: 7 }]
    );
    assert!(app.popup.is_none());

    press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(
        app.latest_notice().map(|n| n.text.as_str()),
        Some("Cancelled")
    );
    assert_eq!(
        app.buffer().selections(),
        [Selection { anchor: 6, head: 7 }]
    );
}

#[test]
fn ctrl_held_object_character_selects_the_same_object() {
    // ctrl+i arrives as Tab in a terminal, which is what `ctrl+k tab` binds to inside.
    let mut plain = App::for_tests(vec![]);
    plain.paste("f(a, (b))");
    plain.set_cursor(6);
    press(&mut plain, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut plain, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut plain, KeyCode::Char('('), KeyModifiers::NONE);

    let mut held = App::for_tests(vec![]);
    held.paste("f(a, (b))");
    held.set_cursor(6);
    press(&mut held, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut held, KeyCode::Tab, KeyModifiers::NONE);
    press(&mut held, KeyCode::Char('b'), KeyModifiers::CONTROL);

    assert_eq!(held.buffer().selections(), plain.buffer().selections());
    assert!(held.popup.is_none());
    assert_ne!(
        held.latest_notice().map(|n| n.text.as_str()),
        Some("Cancelled")
    );
}

#[test]
fn surround_add_and_replace_use_the_typed_delimiters() {
    let mut app = App::for_tests(vec![]);
    app.paste("ab cd");
    app.set_cursor(1);
    press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('s'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('['), KeyModifiers::NONE);
    assert_eq!(app.buffer().text().to_string(), "[ab] cd");

    press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('r'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('['), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('"'), KeyModifiers::NONE);
    assert_eq!(app.buffer().text().to_string(), "\"ab\" cd");

    press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
    press(&mut app, KeyCode::Char('"'), KeyModifiers::NONE);
    assert_eq!(app.buffer().text().to_string(), "ab cd");
}
