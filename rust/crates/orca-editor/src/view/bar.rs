//! The toolbar and its find, replace and go-to-line fields.

use super::*;
use gpui::prelude::FluentBuilder;
use orca_ui::{TextField, TextFieldEvent, primitives::InputDensity};

fn field(placeholder: &'static str, value: String, cx: &mut Context<Editor>) -> Entity<TextField> {
    cx.new(|cx| {
        TextField::new(placeholder, cx)
            .with_value(value)
            .density(InputDensity::Compact)
    })
}

impl Editor {
    pub(super) fn ensure_find_fields(&mut self, cx: &mut Context<Self>) {
        self.goto_field = None;
        if self.find_field.is_some() {
            return;
        }
        let find = field("Find", self.query.clone(), cx);
        let replace = field("Replace", self.replacement.clone(), cx);
        let watch = |replacing: bool, entity: &Entity<TextField>, cx: &mut Context<Self>| {
            cx.subscribe(entity, move |this, _, event: &TextFieldEvent, cx| {
                match event {
                    TextFieldEvent::Changed(next) if replacing => this.replacement.clone_from(next),
                    TextFieldEvent::Changed(next) => this.query.clone_from(next),
                    TextFieldEvent::Focused => this.find = Some(replacing),
                    TextFieldEvent::Submit => this.find_next(false, cx),
                    TextFieldEvent::Cancel => this.close_find(None, cx),
                }
                cx.notify();
            })
        };
        self._find_subs = vec![watch(false, &find, cx), watch(true, &replace, cx)];
        self.find_field = Some(find);
        self.replace_field = Some(replace);
    }

    pub(super) fn open_go_to_line(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.close_find(None, cx);
        // The new field takes the focus, not the document.
        self.refocus = false;
        let input = field("Line[:column]", String::new(), cx);
        self._find_subs =
            vec![
                cx.subscribe(&input, |this, _, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed(next) => this.go_to_line(next, cx),
                    TextFieldEvent::Submit | TextFieldEvent::Cancel => this.close_find(None, cx),
                    TextFieldEvent::Focused => {}
                }),
            ];
        orca_ui::text_field::focus_field(&input, w, cx);
        self.goto_field = Some(input);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.find = None;
        self.find_field = None;
        self.replace_field = None;
        self.goto_field = None;
        self._find_subs.clear();
        match window {
            Some(w) => w.focus(&self.focus, cx),
            // A field's own Enter or Escape has no window here; refocus on the next frame.
            None => self.refocus = true,
        }
        cx.notify();
    }

    pub(super) fn button(&self, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = OrcaTheme::from_app(cx);
        let content = match label {
            "Previous" | "Next" | "Close" => orca_ui::primitives::Button::icon(
                format!("find-{label}"),
                match label {
                    "Previous" => orca_ui::LucideIcon::ChevronUp,
                    "Next" => orca_ui::LucideIcon::ChevronDown,
                    _ => orca_ui::LucideIcon::X,
                },
            )
            .build(&theme),
            "Regex" | "Case" | "Replace all" => {
                orca_ui::primitives::Button::new(format!("find-{label}"), label)
                    .size(orca_ui::primitives::ButtonSize::Xs)
                    .variant(orca_ui::primitives::ButtonVariant::GhostInset)
                    .selected((label == "Regex" && self.regex) || (label == "Case" && self.case))
                    .build(&theme)
            }
            _ => div().child(label).into_any_element(),
        };
        div()
            .id(label)
            .px(px(6.))
            .rounded(px(theme.radii().md))
            .bg(theme.muted())
            .cursor_pointer()
            .child(content)
            .on_click(cx.listener(move |this, _, w, cx| {
                // A toolbar click leaves the keyboard with what is on screen.
                match this.preview() {
                    Some(view) => view.clone().update(cx, |v, cx| v.focus(w, cx)),
                    None => w.focus(&this.focus, cx),
                }
                match label {
                    "Source" => this.set_rendered(false, w, cx),
                    "Preview" => this.set_rendered(true, w, cx),
                    "Fit" => this.zoom(0.),
                    "100%" => this.actual_size(),
                    "−" => this.zoom(0.8),
                    "+" => this.zoom(1.25),
                    "Keep mine" => this.save(true, cx),
                    "Reload" => this.read(cx),
                    "Discard" => this.discard = true,
                    "Cancel" => this.closing = false,
                    "Find" | "Replace" => this.open_find(label == "Replace", w, cx),
                    "Previous" => this.find_next(true, cx),
                    "Next" => this.find_next(false, cx),
                    "Replace all" => this.replace_all(cx),
                    "Regex" => this.regex = !this.regex,
                    "Case" => this.case = !this.case,
                    "Wrap" => {
                        this.wrap = !this.wrap;
                        this.view.scroll_x = px(0.);
                        this.view.top_px = px(0.);
                        this.reveal_caret();
                    }
                    "Save" => this.save(false, cx),
                    _ => this.close_find(Some(w), cx),
                }
                cx.notify()
            }))
    }

    pub(super) fn open_find(&mut self, replace: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.find = Some(replace);
        self.ensure_find_fields(cx);
        let target = if replace {
            &self.replace_field
        } else {
            &self.find_field
        };
        if let Some(f) = target {
            orca_ui::text_field::focus_field(f, w, cx);
        }
    }

    pub(super) fn bar(&self, cx: &mut Context<Self>) -> Div {
        let bar = div().flex().gap(px(4.)).items_center();
        if self.busy {
            return bar.child("Working…");
        }
        if self.closing {
            return bar
                .child("Discard unsaved changes?")
                .child(self.button("Cancel", cx))
                .child(self.button("Discard", cx));
        }
        if self.conflict.is_some() {
            return bar
                .child("File changed on disk")
                .child(self.button("Keep mine", cx))
                .child(self.button("Reload", cx));
        }
        let modes = self.preview.is_some() || self.ext == "svg";
        let bar = bar.when(modes, |bar| {
            let theme = OrcaTheme::from_app(cx);
            let mode = |label, on: bool, this: &Self, cx: &mut Context<Self>| {
                this.button(label, cx).map(|b| {
                    if on {
                        b.bg(theme.primary()).text_color(theme.primary_foreground())
                    } else {
                        b.bg(theme.background())
                    }
                })
            };
            // One bordered switch, apart from the action buttons.
            bar.child(
                div()
                    .flex()
                    .p(px(1.))
                    .mr(px(8.))
                    .border_1()
                    .border_color(theme.border())
                    .rounded(px(theme.radii().md))
                    .child(mode("Source", !self.rendered, self, cx))
                    .child(mode("Preview", self.rendered, self, cx)),
            )
        });
        if self.rendered {
            return bar.child(self.button("Save", cx));
        }
        if let Some(input) = &self.goto_field {
            return bar
                .child("Go to line")
                .child(div().w(px(130.)).child(input.clone()));
        }
        if self.find.is_none() {
            return bar
                .child(self.button("Save", cx))
                .child(self.button("Find", cx))
                .child(self.button("Wrap", cx));
        }
        let count = self.buffer.as_ref().map(|b| {
            let cursor = b.text().char_to_byte(b.state.selections[0].end);
            let before = self.matches.partition_point(|r| r.end <= cursor);
            format!("{before}/{}", self.matches.len())
        });
        let input = |f: &Option<Entity<TextField>>| div().w(px(130.)).children(f.clone());
        bar.child(input(&self.find_field))
            .child(input(&self.replace_field))
            .children(count.filter(|_| !self.query.is_empty()))
            .child(self.button("Regex", cx))
            .child(self.button("Case", cx))
            .child(self.button("Previous", cx))
            .child(self.button("Next", cx))
            .child(self.button("Replace all", cx))
            .child(self.button("Close", cx))
    }
}
