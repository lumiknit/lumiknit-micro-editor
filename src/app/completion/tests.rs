use crate::app::{App, Body, List, Popup};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn selected(app: &App) -> Option<usize> {
    match &app.popup {
        Some(Popup::List(List {
            body: Body::Completion(_),
            selected,
            ..
        })) => Some(*selected),
        _ => None,
    }
}

/// An app with `alp` typed at the end of the last line, and the list open on it. The
/// candidates are `alpha` and `alpine`.
fn typed_prefix() -> App {
    let mut app = App::for_tests(vec![]);
    app.paste("alpha\nalpine\nal\n");
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalp\n");
    assert!(app.completing());
    app
}

#[test]
fn tab_and_shift_tab_cycle_and_preview_the_candidate() {
    let mut app = typed_prefix();

    press(&mut app, KeyCode::Tab);
    assert_eq!(selected(&app), Some(0));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpha\n");

    press(&mut app, KeyCode::Tab);
    assert_eq!(selected(&app), Some(1));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

    // Tab past the last candidate wraps to the first.
    press(&mut app, KeyCode::Tab);
    assert_eq!(selected(&app), Some(0));

    // Shift+Tab from the first candidate wraps to the last.
    app.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(selected(&app), Some(1));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

    // Esc accepts the previewed candidate, as Enter does.
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");
}

#[test]
fn esc_without_a_selected_candidate_closes_the_list_and_keeps_the_text() {
    let mut app = typed_prefix();
    let before = app.buffer().text().to_string();
    press(&mut app, KeyCode::Esc);
    assert!(app.popup.is_none());
    assert_eq!(app.buffer().text().to_string(), before);
    // Nothing was previewed, so the cursor stays at the end of the typed prefix.
    let cursor = "alpha\nalpine\nalp".chars().count();
    assert!(app.buffer().selections() == [crate::app::Selection::cursor(cursor)]);
}

#[test]
fn esc_accepts_the_previewed_candidate_like_enter() {
    let mut app = typed_prefix();
    let before = app.buffer().text().to_string();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    assert_ne!(app.buffer().text().to_string(), before);

    press(&mut app, KeyCode::Esc);
    assert!(app.popup.is_none());
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

    // Accepting is one undo step, the same as Enter.
    app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(app.buffer().text().to_string(), before);
}

#[test]
fn enter_accepts_the_preview_as_one_undo_step() {
    let mut app = typed_prefix();
    let before = app.buffer().text().to_string();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);

    press(&mut app, KeyCode::Enter);
    assert!(app.popup.is_none());
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

    // One undo returns to the text from before the list opened.
    app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    assert_eq!(app.buffer().text().to_string(), before);
}

#[test]
fn typing_keeps_the_previewed_text_and_goes_on() {
    let mut app = typed_prefix();
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalphax\n");
}
