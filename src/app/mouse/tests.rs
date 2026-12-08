use super::*;
use crate::app::{Body, List, Popup};
use crossterm::event::{KeyCode, KeyModifiers};

#[test]
fn clicking_completion_selects_then_accepts() {
    let mut app = App::for_tests(vec![]);
    app.paste("alpha\nalpine\nal\n");
    app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    let before = app.buffer().text().to_string();
    assert!(matches!(
        &app.popup,
        Some(Popup::List(List { body: Body::Completion(list), .. })) if list.candidates.len() >= 2
    ));

    // Clicking a different item selects it and leaves the buffer alone.
    app.popup_click(1);
    assert!(matches!(
        &app.popup,
        Some(Popup::List(List { body: Body::Completion(list), selected: 1, .. })) if list.armed
    ));
    assert_eq!(app.buffer().text().to_string(), before);

    // Clicking the already-selected item accepts it.
    app.popup_click(1);
    assert!(app.popup.is_none());
    assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");
}
