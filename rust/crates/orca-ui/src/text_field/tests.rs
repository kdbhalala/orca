use super::*;
use gpui::{
    AppContext as _, EntityInputHandler as _, TestAppContext, VisualContext as _, px, size,
};
use orca_theme::ThemeScheme;

use crate::store::AppStore;

fn with_field(
    init: impl FnOnce(&mut Context<TextField>) -> TextField + 'static,
    check: impl FnOnce(&mut gpui::VisualTestContext, &gpui::Entity<TextField>),
) {
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
    });
    let (field, cx) = cx.add_window_view(|_, cx| init(cx));
    let _ = size(px(320.0), px(120.0));
    check(cx, &field);
}

#[test]
fn ime_marked_text_uses_utf16_ranges_across_surrogate_pairs() {
    with_field(
        |cx| TextField::new("Input", cx).with_value("a😀b"),
        |cx, field| {
            // UTF-16 offsets: "a"=0..1, "😀"=1..3, "b"=3..4. Place caret after "😀".
            cx.update_window(cx.window_handle(), |_, window, cx| {
                field.update(cx, |f, cx| {
                    f.set_selection_chars(2..2, cx);
                    let sel = f.selected_text_range(false, window, cx).unwrap();
                    assert_eq!(sel.range, 3..3);

                    // Begin IME composition: "ni" at UTF-16 3..3.
                    f.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
                    assert_eq!(f.value(), "a😀nib");
                    assert_eq!(f.marked_text_range(window, cx), Some(3..5));
                    let mut adj = None;
                    assert_eq!(
                        f.text_for_range(3..5, &mut adj, window, cx).as_deref(),
                        Some("ni")
                    );
                    assert_eq!(adj, Some(3..5));

                    // Update composition to CJK "你".
                    f.replace_and_mark_text_in_range(None, "你", None, window, cx);
                    assert_eq!(f.value(), "a😀你b");
                    assert_eq!(f.marked_text_range(window, cx), Some(3..4));

                    // Commit final text "你好".
                    f.replace_text_in_range(None, "你好", window, cx);
                    assert_eq!(f.value(), "a😀你好b");
                    assert_eq!(f.marked_text_range(window, cx), None);

                    // One undo reverts the whole composition back to "a😀b".
                    f.undo(cx);
                    assert_eq!(f.value(), "a😀b");
                    f.redo(cx);
                    assert_eq!(f.value(), "a😀你好b");
                });
            })
            .unwrap();
        },
    );
}

#[test]
fn undo_after_paste_is_its_own_step_and_strips_controls() {
    with_field(
        |cx| TextField::new("Single", cx),
        |cx, field| {
            field.update(cx, |f, cx| {
                f.insert_text("a", true, cx);
                f.insert_text("b", true, cx);
                f.paste_text("1\r\n2\u{7}", cx);
                assert_eq!(f.value(), "ab12");
                f.insert_text("c", true, cx);
                f.insert_text("d", true, cx);
                assert_eq!(f.value(), "ab12cd");

                f.undo(cx);
                assert_eq!(f.value(), "ab12");
                f.undo(cx);
                assert_eq!(f.value(), "ab");
                f.undo(cx);
                assert_eq!(f.value(), "");
                f.redo(cx);
                f.redo(cx);
                assert_eq!(f.value(), "ab12");
            });
        },
    );
}

#[test]
fn paste_bounds_single_and_multiline() {
    with_field(
        |cx| TextField::new("Single", cx),
        |cx, field| {
            field.update(cx, |f, cx| {
                let big = "a".repeat(MAX_SINGLE_LINE_PASTE_BYTES + 100);
                f.paste_text(&big, cx);
                assert_eq!(f.value().len(), MAX_SINGLE_LINE_PASTE_BYTES);
            });
        },
    );
    with_field(
        |cx| TextField::new("Multi", cx).multiline(true),
        |cx, field| {
            field.update(cx, |f, cx| {
                let big = "x\n".repeat(MAX_MULTILINE_PASTE_BYTES / 2 + 50);
                f.paste_text(&big, cx);
                assert_eq!(f.value().len(), MAX_MULTILINE_PASTE_BYTES);
                assert!(f.value().contains('\n'));
            });
        },
    );
}

#[test]
fn password_mode_disables_copy_cut_redacts_debug_and_zeroizes_on_drop() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
    });
    let (field, cx) = cx.add_window_view(|_, cx| {
        TextField::new("Password", cx)
            .password(true)
            .with_value("s3cr3t👩‍💻")
    });
    cx.update_window(cx.window_handle(), |_, window, cx| {
        field.update(cx, |f, cx| {
            f.select_all(cx);
            assert_eq!(f.selected_text(), None);
            assert_eq!(f.cut_selection(cx), None);
            assert_eq!(f.value(), "s3cr3t👩‍💻");
            let dbg = format!("{f:?}");
            assert!(!dbg.contains("s3cr3t"));
            assert!(dbg.contains("<redacted>"));
            let mut adj = None;
            assert_eq!(f.text_for_range(0..6, &mut adj, window, cx), None);
            // Display renders one bullet per grapheme cluster (7 total).
            assert_eq!(f.display_text(), "•••••••");
            assert_eq!(f.display_byte_for_char(6), 6 * PASSWORD_DOT.len_utf8());
            assert_eq!(
                f.char_for_display_byte(7 * PASSWORD_DOT.len_utf8()),
                f.value().chars().count()
            );
            // Explicit clear also wipes history.
            f.clear(cx);
            assert_eq!(f.value(), "");
            f.undo(cx);
            assert_eq!(f.value(), "");
        });
    })
    .unwrap();
}

#[test]
fn typing_through_input_handler_groups_word_and_breaks_on_move_paste_or_pause() {
    with_field(
        |cx| TextField::new("Input", cx),
        |cx, field| {
            cx.update_window(cx.window_handle(), |_, window, cx| {
                field.update(cx, |f, cx| {
                    for ch in ["h", "e", "l", "l", "o"] {
                        f.replace_text_in_range(None, ch, window, cx);
                    }
                    assert_eq!(f.value(), "hello");
                    f.undo(cx);
                    assert_eq!(f.value(), "");
                    f.redo(cx);
                    assert_eq!(f.value(), "hello");

                    // Moving the caret starts a new undo group.
                    f.move_caret(0, false, cx);
                    for ch in ["A", "B"] {
                        f.replace_text_in_range(None, ch, window, cx);
                    }
                    assert_eq!(f.value(), "ABhello");
                    f.undo(cx);
                    assert_eq!(f.value(), "hello");

                    // Paste starts its own undo step.
                    f.move_caret(5, false, cx);
                    f.replace_text_in_range(None, "x", window, cx);
                    f.replace_text_in_range(None, "y", window, cx);
                    f.paste_text("!", cx);
                    f.replace_text_in_range(None, "z", window, cx);
                    assert_eq!(f.value(), "helloxy!z");
                    f.undo(cx);
                    assert_eq!(f.value(), "helloxy!");
                    f.undo(cx);
                    assert_eq!(f.value(), "helloxy");
                    f.undo(cx);
                    assert_eq!(f.value(), "hello");

                    // A typing pause starts a new undo group.
                    f.replace_text_in_range(None, "1", window, cx);
                    f.last_edit_at =
                        Some(Instant::now() - UNDO_GROUP_PAUSE - Duration::from_millis(10));
                    f.replace_text_in_range(None, "2", window, cx);
                    assert_eq!(f.value(), "hello12");
                    f.undo(cx);
                    assert_eq!(f.value(), "hello1");
                    f.undo(cx);
                    assert_eq!(f.value(), "hello");
                });
            })
            .unwrap();
        },
    );
}

#[test]
fn debug_never_exposes_plain_field_contents() {
    with_field(
        |cx| TextField::new("Token", cx).with_value("super-private-value"),
        |cx, field| {
            field.read_with(cx, |f, _| {
                let dbg = format!("{f:?}");
                assert!(!dbg.contains("super-private-value"));
            });
        },
    );
}

struct Narrow(gpui::Entity<TextField>);

impl gpui::Render for Narrow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        gpui::div().w(px(160.0)).child(self.0.clone())
    }
}

#[test]
fn wrapped_rows_keep_home_end_column_height_and_drag_selection() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
    });
    let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi";
    let (view, cx) = cx.add_window_view(|window, cx| {
        let field = cx.new(|cx| {
            TextField::new("Body", cx)
                .multiline(true)
                .max_lines(4)
                .with_value(format!("{long}\nab\n{long}"))
        });
        focus_field(&field, window, cx);
        Narrow(field)
    });
    let field = view.read_with(cx, |v, _| v.0.clone());
    cx.run_until_parked();
    let caret = |cx: &mut gpui::VisualTestContext| field.read_with(cx, |f, _| f.caret_char());
    let row = |cx: &mut gpui::VisualTestContext| {
        field.read_with(cx, |f, _| {
            let layout = f.last_layout.borrow();
            let layout = layout.as_ref().unwrap();
            let at = f.display_byte_for_char(f.caret_char());
            let y = layout.bounds_for_bytes(at..at).origin.y - layout.origin.y;
            (y / layout.line_height).round() as usize
        })
    };

    let (height, line_height) = field.read_with(cx, |f, _| {
        let layout = f.last_layout.borrow();
        let layout = layout.as_ref().unwrap();
        (layout.viewport.size.height, layout.line_height)
    });
    assert!(
        (height - line_height * 4.0).abs() < px(1.0),
        "grows by wrapped rows"
    );

    // Second wrapped row of the first line.
    field.update(cx, |f, cx| f.set_selection_chars(0..0, cx));
    cx.simulate_keystrokes("down end");
    let end = caret(cx);
    assert_eq!(row(cx), 1);
    cx.simulate_keystrokes("end");
    assert_eq!((caret(cx), row(cx)), (end, 1));
    cx.simulate_keystrokes("home");
    let home = caret(cx);
    assert!(home < end);
    cx.simulate_keystrokes("home");
    assert_eq!((caret(cx), row(cx)), (home, 1));
    cx.simulate_keystrokes("shift-end");
    field.read_with(cx, |f, _| {
        assert_eq!(f.buffer.state.selections[0], home..end);
    });

    // Down across the short "ab" line keeps the column.
    let short = long.chars().count() + 1;
    field.update(cx, |f, cx| f.set_selection_chars(short - 2..short - 2, cx));
    let start_row = row(cx);
    cx.simulate_keystrokes("home right right right right right down");
    assert_eq!(row(cx), start_row + 1);
    assert_eq!(caret(cx), short + 2);
    cx.simulate_keystrokes("down");
    assert_eq!(caret(cx), short + 3 + 5);
    cx.simulate_keystrokes("up up");
    assert_eq!(row(cx), start_row);

    // A drag keeps selecting outside the field and stops on release.
    field.update(cx, |f, cx| f.set_selection_chars(0..0, cx));
    cx.run_until_parked();
    let origin = field.read_with(cx, |f, _| {
        f.last_layout.borrow().as_ref().unwrap().viewport.origin
    });
    let none = gpui::Modifiers::default();
    let outside = gpui::point(px(900.0), px(900.0));
    cx.simulate_mouse_down(
        origin + gpui::point(px(1.0), px(1.0)),
        MouseButton::Left,
        none,
    );
    cx.run_until_parked();
    cx.simulate_mouse_move(outside, MouseButton::Left, none);
    cx.simulate_mouse_up(outside, MouseButton::Left, none);
    let selected = field.read_with(cx, |f, _| f.buffer.state.selections[0].clone());
    assert!(selected.len() > 3, "{selected:?}");
    cx.run_until_parked();
    cx.simulate_mouse_move(origin, None, none);
    field.read_with(cx, |f, _| {
        assert!(!f.selecting);
        assert_eq!(f.buffer.state.selections[0], selected);
    });
}
