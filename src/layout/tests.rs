use super::*;
use crate::buffer::{Direction, Edit, Selection};

fn view_options() -> ViewOptions {
    // The shipped default hides line numbers; these tests exercise numbering.
    ViewOptions {
        line_numbers: LineNumbers::Absolute,
        ..crate::config::Config::defaults().unwrap().settings.view
    }
}

#[test]
fn scrolling_leaves_the_cursor_in_place_and_focus_uses_the_margin() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text(&"abc\n".repeat(20), Edit::Command, 0);
    buffer.move_to_line(8);
    let original = buffer.selections()[0];
    let mut view = View::default();
    let options = view_options();

    let focused = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
    assert_eq!(focused.cursor.unwrap().1, 3);
    view.scroll(&buffer, true, 6, options.wrap);
    let detached = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
    assert!(detached.cursor.is_none());
    assert_eq!(buffer.selections()[0], original);

    view.focus_cursor();
    let focused = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
    assert_eq!(focused.cursor.unwrap().1, 1);
}

#[test]
fn mouse_coordinates_map_through_gutter_wrap_and_wide_graphemes() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("ab한cdefghij", Edit::Command, 0);
    buffer.move_to_line(1);
    let mut view = View::default();
    let viewport = Viewport::build(&buffer, &mut view, 14, 5, &view_options(), 0, None);
    assert_eq!(viewport.position_at(8, 0), Some(2));
    assert_eq!(viewport.position_at(9, 0), Some(2));
    assert_eq!(viewport.position_at(6, 1), Some(6));
}

#[test]
fn hiding_gutter_columns_updates_cursor_and_mouse_coordinates() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("abc", Edit::Command, 0);
    buffer.move_to_line(1);
    let mut view = View::default();
    let mut options = ViewOptions {
        line_numbers: LineNumbers::Off,
        ..view_options()
    };
    for (diagnostics, diff, text_column) in
        [(true, true, 3), (false, true, 2), (false, false, 1)]
    {
        options.gutter.diagnostics = diagnostics;
        options.gutter.diff = diff;
        let viewport = Viewport::build(&buffer, &mut view, 20, 5, &options, 0, None);
        assert_eq!(viewport.cursor, Some((text_column, 0)));
        assert_eq!(viewport.position_at(text_column + 1, 0), Some(1));
    }
}

#[test]
fn changes_reuse_layout_for_unchanged_prefix_lines() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("first\nsecond", Edit::Command, 0);
    let mut view = View::default();
    let first = view.cache.get(&buffer, 0, None);
    let second = view.cache.get(&buffer, 1, None);

    let edit = buffer.type_text("!", Edit::Command, 10).unwrap();
    view.apply_change(&edit, &buffer);
    assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
    assert!(!Rc::ptr_eq(&second, &view.cache.get(&buffer, 1, None)));

    let undo = buffer.history(false).unwrap();
    view.apply_change(&undo, &buffer);
    assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
    assert_eq!(view.cache.get(&buffer, 1, None).text, "second");
}

#[test]
fn layouts_follow_unedited_lines_when_line_and_character_offsets_shift() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("first\r\n한글\r\nthird", Edit::Command, 10);
    let mut view = View::default();
    let middle = view.cache.get(&buffer, 1, None);
    let last = view.cache.get(&buffer, 2, None);
    buffer.set_selections(vec![Selection::cursor(0)]);
    let change = buffer.type_text("extra\r\n", Edit::Command, 10).unwrap();
    view.apply_change(&change, &buffer);
    assert!(Rc::ptr_eq(&middle, &view.cache.get(&buffer, 2, None)));
    assert!(Rc::ptr_eq(&last, &view.cache.get(&buffer, 3, None)));
    buffer.move_to_line(1);
    let options = ViewOptions {
        wrap: false,
        ..view_options()
    };
    let viewport = Viewport::build(&buffer, &mut view, 30, 10, &options, 0, None);
    assert_eq!(
        viewport.position_at(8, 2),
        Some(buffer.text().line_to_char(2) + 1)
    );

    let undo = buffer.history(false).unwrap();
    view.apply_change(&undo, &buffer);
    assert!(Rc::ptr_eq(&middle, &view.cache.get(&buffer, 1, None)));
    assert!(Rc::ptr_eq(&last, &view.cache.get(&buffer, 2, None)));
}

#[test]
fn wrap_keeps_wide_graphemes_together_and_moves_by_visual_row() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("abc한d\nxyz", Edit::Command, 1000);
    let line = LineLayout::new(buffer.text().line(0), Some(4), buffer.tab_width());
    assert_eq!(line.segments, [0..3, 3..5]);
    assert_eq!(line.locate(3), (1, 0));
    assert_eq!(line.locate(4), (1, 2));
    assert_eq!(line.locate(5), (1, 3));

    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.move_cursor(Direction::Down, true, Some(4));
    assert_eq!(buffer.selections(), [Selection { anchor: 2, head: 4 }]);
    buffer.move_cursor(Direction::Down, false, Some(4));
    assert_eq!(buffer.selections(), [Selection::cursor(8)]);
}

#[test]
fn line_number_width_stays_stable_and_tiny_viewports_leave_room_for_text() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text(&"x\n".repeat(120), Edit::Command, 1000);
    buffer.move_to_line(95);
    let mut view = View::default();
    let absolute = Viewport::build(&buffer, &mut view, 30, 10, &view_options(), 0, None);
    assert_eq!(absolute.number_width, 3);
    buffer.move_to_line(100);
    let absolute = Viewport::build(&buffer, &mut view, 30, 10, &view_options(), 0, None);
    assert_eq!(absolute.number_width, 3);
    assert_eq!(absolute.rows.last().unwrap().index.line, 99);

    let relative = ViewOptions {
        line_numbers: LineNumbers::Relative,
        ..view_options()
    };
    assert_eq!(
        Viewport::build(&buffer, &mut view, 30, 10, &relative, 0, None).number_width,
        3
    );
    let tiny = Viewport::build(&buffer, &mut view, 1, 0, &relative, 0, None);
    assert_eq!(tiny.text_width, 1);
    assert!(!tiny.markers);
}
