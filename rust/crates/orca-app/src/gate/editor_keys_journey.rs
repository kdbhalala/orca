//! Editor behavior inside `golden-file-open-edit-save`, through the same input path.

use super::{Gate, WAIT_TIMEOUT};
use gpui::{
    AnyWindowHandle, AppContext as _, AsyncApp, Bounds, Entity, EntityInputHandler as _, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, point, px,
};
use orca_editor::Editor;

const MAC: bool = cfg!(target_os = "macos");

fn key(mac: &'static str, other: &'static str) -> &'static str {
    if MAC { mac } else { other }
}

fn text(editor: &Entity<Editor>, cx: &mut AsyncApp) -> String {
    cx.read_entity(editor, |e, _| e.text().unwrap_or_default())
}

/// Screen bounds of the caret, as the IME would ask for them.
fn caret(
    gate: &Gate,
    editor: &Entity<Editor>,
    cx: &mut AsyncApp,
) -> anyhow::Result<Bounds<Pixels>> {
    gate.frame(cx)?;
    AnyWindowHandle::from(gate.window)
        .update(cx, |_, w, cx| {
            editor.update(cx, |e, cx| {
                let at = e.selected_text_range(false, w, cx)?.range;
                e.bounds_for_range(at.start..at.start, Bounds::default(), w, cx)
            })
        })?
        .ok_or_else(|| anyhow::anyhow!("No caret bounds"))
}

#[track_caller]
fn expect_end(
    editor: &Entity<Editor>,
    end: &str,
    what: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let text = text(editor, cx);
    anyhow::ensure!(
        text.ends_with(end),
        "{what}: expected …{end:?}, got {text:?}"
    );
    Ok(())
}

fn mouse(gate: &Gate, event: PlatformInput, cx: &mut AsyncApp) -> anyhow::Result<()> {
    AnyWindowHandle::from(gate.window).update(cx, |_, w, cx| {
        let _ = w.dispatch_event(event, cx);
    })?;
    Ok(())
}

async fn scrollbar(gate: &Gate, editor: &Entity<Editor>, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let select_all = key("cmd-a", "ctrl-a");
    gate.press_spec(select_all, cx)?;
    gate.type_text("x", cx).await?;
    gate.press_spec("home", cx)?;
    let at = caret(gate, editor, cx)?;
    let (area, _) = cx.read_entity(editor, |e, _| e.viewport());
    let right = area.right() - px(4.);
    let down = |position| {
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            click_count: 1,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            first_mouse: false,
        })
    };
    let up = |position| {
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            click_count: 1,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
        })
    };
    let edge = point(right, at.top() + at.size.height / 2.);
    mouse(gate, down(edge), cx)?;
    mouse(gate, up(edge), cx)?;
    gate.type_text("y", cx).await?;
    anyhow::ensure!(
        text(editor, cx) == "xy",
        "Right edge should place caret at end of short line"
    );
    gate.press_spec(select_all, cx)?;
    AnyWindowHandle::from(gate.window).update(cx, |_, w, cx| {
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(None, &"line\n".repeat(200), w, cx)
        });
    })?;
    gate.press_spec(key("cmd-up", "ctrl-home"), cx)?;
    gate.frame(cx)?;
    let track = point(right, area.top() + area.size.height / 2.);
    mouse(gate, down(track), cx)?;
    gate.frame(cx)?;
    let top = cx.read_entity(editor, |e, _| e.viewport().1);
    anyhow::ensure!(top > 0, "Scrollbar click did not scroll");
    let outside = point(area.left() - px(60.), area.top());
    mouse(gate, up(outside), cx)?;
    gate.frame(cx)?;
    mouse(
        gate,
        PlatformInput::MouseMove(MouseMoveEvent {
            position: outside,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }),
        cx,
    )?;
    gate.frame(cx)?;
    anyhow::ensure!(
        cx.read_entity(editor, |e, _| e.viewport().1) == top,
        "Unrelated drag scrolled editor"
    );
    mouse(gate, up(outside), cx)?;
    Ok(())
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let editor = gate
        .window
        .update(cx, |shell, _, cx| shell.tab_groups.read(cx).active_editor())?
        .ok_or_else(|| anyhow::anyhow!("No editor"))?;
    let original = text(&editor, cx);
    let end = key("cmd-down", "ctrl-end");

    gate.press_spec(end, cx)?;
    gate.press_spec("enter", cx)?;
    gate.type_text("  alpha beta", cx).await?;
    gate.press_spec(key("alt-left", "ctrl-left"), cx)?;
    gate.type_text("X", cx).await?;
    expect_end(&editor, "  alpha Xbeta", "Word left", cx)?;

    gate.press_spec("end", cx)?;
    gate.press_spec("enter", cx)?;
    gate.type_text("next", cx).await?;
    expect_end(
        &editor,
        "\n  alpha Xbeta\n  next",
        "Enter keeps indentation",
        cx,
    )?;

    let comment = key("cmd-/", "ctrl-/");
    gate.press_spec(comment, cx)?;
    expect_end(&editor, "\n  <!-- next -->", "Line comment", cx)?;
    gate.press_spec(comment, cx)?;

    gate.type_text(" word", cx).await?;
    gate.press_spec(key("cmd-z", "ctrl-z"), cx)?;
    expect_end(&editor, "\n  next ", "One undo removes one word", cx)?;

    gate.press_spec("ctrl-g", cx)?;
    gate.frame(cx)?;
    gate.type_text("1", cx).await?;
    gate.press_spec("enter", cx)?;
    gate.frame(cx)?;
    gate.press_spec("home", cx)?;
    gate.type_text("G", cx).await?;
    anyhow::ensure!(text(&editor, cx).starts_with("G# "), "Go to line 1");

    // Double-click inside the first word of the title selects it.
    for _ in 0..4 {
        gate.press_spec("right", cx)?;
    }
    let at = caret(gate, &editor, cx)?;
    let position = point(at.left(), at.top() + at.size.height / 2.);
    AnyWindowHandle::from(gate.window).update(cx, |_, w, cx| {
        let down = MouseDownEvent {
            position,
            click_count: 2,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            position,
            click_count: 2,
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
        };
        let _ = w.dispatch_event(PlatformInput::MouseDown(down), cx);
        let _ = w.dispatch_event(PlatformInput::MouseUp(up), cx);
    })?;
    gate.type_text("Z", cx).await?;
    anyhow::ensure!(
        text(&editor, cx).starts_with("G# Z E2E"),
        "Double-click selects a word: {:?}",
        text(&editor, cx)
    );

    // A long line scrolls sideways and keeps the caret on screen.
    gate.press_spec(end, cx)?;
    gate.press_spec("enter", cx)?;
    let start = caret(gate, &editor, cx)?.left();
    gate.type_text(&"long ".repeat(60), cx).await?;
    let typed = caret(gate, &editor, cx)?;
    let width = gate.window.update(cx, |_, w, _| w.viewport_size().width)?;
    anyhow::ensure!(
        typed.left() > start && typed.right() <= width,
        "Caret left the window: {typed:?}, width {width:?}"
    );
    gate.shot("editor-long-line", cx)?;
    // Home stops at the indentation, then goes to column 0, scrolling back.
    gate.press_spec("home", cx)?;
    let indented = caret(gate, &editor, cx)?.left();
    gate.press_spec("home", cx)?;
    let column_0 = caret(gate, &editor, cx)?.left();
    anyhow::ensure!(
        indented == start && column_0 < start,
        "Home toggle: {indented:?}, {column_0:?}, typed from {start:?}"
    );

    gate.press_spec(key("cmd-a", "ctrl-a"), cx)?;
    gate.type_text("x", cx).await?;
    gate.type_text("{", cx).await?;
    expect_end(&editor, "x{}", "pair", cx)?;
    gate.press_spec("enter", cx)?;
    let doc = text(&editor, cx);
    anyhow::ensure!(
        doc.starts_with("x{\n")
            && doc.ends_with('}')
            && !doc[3..doc.len() - 1].is_empty()
            && doc[3..doc.len() - 1].trim().is_empty()
    );
    scrollbar(gate, &editor, cx).await?;
    // Leave the file as the rest of the journey expects it.
    gate.press_spec(key("cmd-a", "ctrl-a"), cx)?;
    let undo = key("cmd-z", "ctrl-z");
    for _ in 0..600 {
        if text(&editor, cx) == original {
            break;
        }
        gate.press_spec(undo, cx)?;
    }
    gate.wait_for(
        "undo back to the start",
        |cx| text(&editor, cx) == original,
        WAIT_TIMEOUT,
        cx,
    )
    .await
}
