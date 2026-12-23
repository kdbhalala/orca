//! One list item per block; only visible blocks are shaped.

use super::view::{Loaded, MarkdownView};
use super::{Block, Callout, Image, Kind};
use gpui::prelude::FluentBuilder;
use gpui::*;
use orca_ui::OrcaTheme;
use std::ops::Range;

const MEASURE: f32 = 780.;
const PAD: f32 = 24.;

/// Border and title colors, as today's callout component.
fn callout_colors(callout: Callout, theme: &OrcaTheme) -> (Hsla, Hsla) {
    match callout {
        Callout::None => (theme.border(), theme.muted_foreground()),
        Callout::Note => (theme.callout_note(), theme.callout_note()),
        Callout::Tip => (theme.status_success(), theme.status_success()),
        Callout::Important => (theme.callout_important(), theme.callout_important()),
        Callout::Warning => (theme.status_warning(), theme.status_warning_text()),
        Callout::Caution => (theme.destructive(), theme.destructive()),
    }
}

fn checkbox(done: bool, theme: &OrcaTheme) -> Div {
    div()
        .flex_none()
        .size(px(14.))
        .mt(px(3.))
        .mr(px(7.))
        .rounded(px(4.))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .map(|d| {
            if done {
                d.bg(theme.primary())
                    .border_color(theme.primary())
                    .child(orca_ui::icons::icon(
                        orca_ui::LucideIcon::Check,
                        px(11.),
                        theme.primary_foreground(),
                    ))
            } else {
                d.border_color(theme.foreground().opacity(0.55))
            }
        })
}

fn mono() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(windows) {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    }
}

impl Render for MarkdownView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let width = self.list.viewport_bounds().size.width;
        // The first frame has no size yet; images then draw once more at the real width.
        if width != self.width {
            self.width = width;
            self.list.remeasure();
        }
        let mut root = div()
            .id("markdown")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background())
            .text_color(theme.foreground())
            .text_size(px(theme.styleguide.subtext_font_px + 2.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            );
        if let Some(field) = &self.find {
            let (at, count) = self.match_count();
            root = root.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .px(px(8.))
                    .py(px(4.))
                    .child(div().w(px(180.)).child(field.clone()))
                    .child(format!("{at}/{count}")),
            );
        }
        root.child(
            list(
                self.list.clone(),
                cx.processor(|this, i, _, cx| this.block(i, cx)),
            )
            .flex_1()
            .size_full(),
        )
    }
}

impl MarkdownView {
    /// One block with its selection and copy keys, for a host with its own list.
    pub fn row(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                // Only select-all and copy: the host owns scrolling and find.
                if e.keystroke.modifiers.secondary(cx)
                    && matches!(e.keystroke.key.as_str(), "a" | "c")
                {
                    this.key(e, w, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(self.block(i, cx))
            .into_any_element()
    }

    /// Runs for a slice of one block's text, with selection, find, link and syntax styles.
    fn runs(&self, i: usize, slice: Range<usize>, theme: &OrcaTheme) -> Vec<TextRun> {
        let block = &self.blocks[i];
        let palette = crate::syntax::palette(theme);
        let selected = self.selection.and_then(|(a, b)| {
            let (from, to) = (a.min(b), a.max(b));
            (from.0 <= i && i <= to.0).then(|| {
                let start = if i == from.0 { from.1 } else { 0 };
                let end = if i == to.0 { to.1 } else { block.text.len() };
                start..end
            })
        });
        let first = self.matches.partition_point(|m| m.0 < i);
        let found: Vec<_> = self.matches[first..]
            .iter()
            .take_while(|m| m.0 == i)
            .enumerate()
            .map(|(n, m)| (m.1.clone(), first + n == self.current))
            .collect();
        let mut edges = vec![slice.start, slice.end];
        {
            let mut add = |r: &Range<usize>| {
                for at in [r.start, r.end] {
                    if at > slice.start && at < slice.end && block.text.is_char_boundary(at) {
                        edges.push(at);
                    }
                }
            };
            block.spans.iter().for_each(|s| add(&s.0));
            block.links.iter().for_each(|l| add(&l.0));
            found.iter().for_each(|f| add(&f.0));
            selected.iter().for_each(&mut add);
        }
        edges.sort_unstable();
        edges.dedup();
        let heading = matches!(block.kind, Kind::Heading(_) | Kind::Title(_));
        let code = matches!(block.kind, Kind::Code | Kind::FrontMatter);
        edges
            .windows(2)
            .map(|w| {
                let (start, end) = (w[0], w[1]);
                let holds = |r: &Range<usize>| r.start <= start && end <= r.end;
                let mut style = super::parse::Style::default();
                for (_, s) in block.spans.iter().filter(|s| holds(&s.0)) {
                    style.bold |= s.bold;
                    style.italic |= s.italic;
                    style.strike |= s.strike;
                    style.code |= s.code;
                    style.color |= s.color;
                }
                let link = block.links.iter().any(|l| holds(&l.0));
                let mono_run = code || style.code;
                let mut font = font(if mono_run { mono() } else { ".SystemUIFont" });
                if style.bold || heading {
                    font.weight = FontWeight::BOLD;
                }
                if style.italic {
                    font.style = FontStyle::Italic;
                }
                let background = if found.iter().any(|f| holds(&f.0) && f.1) {
                    Some(theme.status_warning_border())
                } else if found.iter().any(|f| holds(&f.0)) {
                    Some(theme.status_warning_background())
                } else if selected.as_ref().is_some_and(holds) {
                    Some(theme.selection_bg())
                } else {
                    style.code.then(|| theme.muted())
                };
                // Plain quotes are muted; a callout's body is ordinary text.
                let muted = block.kind == Kind::FrontMatter
                    || (block.quotes.last() == Some(&Callout::None) && !code);
                let color = if let Kind::Title(callout) = block.kind {
                    callout_colors(callout, theme).1
                } else if muted {
                    theme.muted_foreground()
                } else {
                    palette[usize::from(style.color & 7)]
                };
                TextRun {
                    len: end - start,
                    font,
                    color,
                    background_color: background,
                    underline: link.then(|| UnderlineStyle {
                        thickness: px(1.),
                        color: Some(color.opacity(0.4)),
                        wavy: false,
                    }),
                    strikethrough: style.strike.then(|| StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(color),
                    }),
                }
            })
            .collect()
    }

    /// A selectable piece of a block's text.
    fn text(
        &self,
        i: usize,
        slice: Range<usize>,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = SharedString::from(self.blocks[i].text[slice.clone()].to_owned());
        let styled = StyledText::new(text).with_runs(self.runs(i, slice.clone(), theme));
        let layout = styled.layout().clone();
        let moved = layout.clone();
        let released = layout.clone();
        let base = slice.start;
        let at = move |layout: &TextLayout, position| {
            base + layout.index_for_position(position).unwrap_or_else(|n| n)
        };
        div()
            .min_h(px(18.))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    w.focus(&this.focus, cx);
                    let head = (i, at(&layout, e.position));
                    let anchor = this
                        .selection
                        .filter(|_| e.modifiers.shift)
                        .map_or(head, |s| s.0);
                    this.selection = Some((anchor, head));
                    this.dragging = true;
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if this.dragging
                    && e.dragging()
                    && let Some((_, head)) = &mut this.selection
                {
                    let next = (i, at(&moved, e.position));
                    if *head != next {
                        *head = next;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                    this.dragging = false;
                    if this.selection.is_some_and(|(a, b)| a != b) {
                        return;
                    }
                    if let Ok(n) = released.index_for_position(e.position)
                        && let Some((_, url)) = this.blocks[i]
                            .links
                            .iter()
                            .find(|l| l.0.contains(&(base + n)))
                    {
                        let url = url.clone();
                        this.open_url(&url, cx);
                    }
                }),
            )
            .child(styled)
    }

    /// The images of one paragraph, in a row that wraps.
    fn pictures(&mut self, i: usize, images: &[Image], cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .children(images.iter().enumerate().map(|(n, image)| {
                let alt = self.blocks[i].text[image.alt.clone()].to_owned();
                self.picture((i, n), image, alt, cx)
            }))
            .into_any_element()
    }

    fn picture(
        &mut self,
        (i, n): (usize, usize),
        image: &Image,
        alt: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.load(&image.url, cx);
        let theme = OrcaTheme::from_app(cx);
        let viewport = self.width;
        let width = if viewport > px(0.) {
            (f32::from(viewport) - PAD * 2.).min(MEASURE)
        } else {
            MEASURE
        };
        let link = image.link.clone();
        let content = match self.images.get(&image.url) {
            Some(Loaded::Ready(p)) => {
                let scale = (width / p.width as f32).min(1.);
                img(ImageSource::Render(p.image.clone()))
                    .w(px(p.width as f32 * scale))
                    .h(px(p.height as f32 * scale))
                    .into_any_element()
            }
            Some(Loaded::Loading) => div().h(px(18.)).into_any_element(),
            _ => div()
                .px(px(8.))
                .py(px(4.))
                .border_1()
                .border_color(theme.border())
                .rounded(px(theme.radii().md))
                .text_color(theme.muted_foreground())
                .child(if alt.is_empty() {
                    "Image unavailable".to_owned()
                } else {
                    alt
                })
                .into_any_element(),
        };
        div()
            .id(("image", i * 64 + n))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(url) = &link {
                    this.open_url(url, cx);
                }
            }))
            .child(content)
            .into_any_element()
    }

    fn block(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = OrcaTheme::from_app(cx);
        let Some(block) = self.blocks.get(i).cloned() else {
            return div().into_any_element();
        };
        let Block {
            kind, first, last, ..
        } = *block;
        let base = f32::from(px(theme.styleguide.subtext_font_px + 2.));
        let all = 0..block.text.len();
        let body: AnyElement = match kind {
            Kind::Rule => div()
                .h(px(1.))
                .w_full()
                .bg(theme.border())
                .into_any_element(),
            Kind::Image => self.pictures(i, &block.images, cx),
            Kind::Heading(level) => {
                let scale = [1.85, 1.4, 1.2, 1.05, 1., 0.95][usize::from(level.clamp(1, 6) - 1)];
                self.text(i, all, &theme, cx)
                    .text_size(px(base * scale))
                    .when(level <= 2, |d| {
                        d.pb(px(4.)).border_b_1().border_color(theme.border())
                    })
                    .into_any_element()
            }
            Kind::Code | Kind::FrontMatter => div()
                .px(px(12.))
                .text_size(px(base - 1.))
                .bg(theme.card())
                .border_l_1()
                .border_r_1()
                .border_color(theme.border())
                .when(first, |d| {
                    d.pt(px(8.)).border_t_1().rounded_t(px(theme.radii().md))
                })
                .when(first && kind == Kind::FrontMatter, |d| {
                    d.child(
                        div()
                            .text_color(theme.muted_foreground())
                            .text_size(px(10.))
                            .child("FRONT MATTER"),
                    )
                })
                .when(last, |d| {
                    d.pb(px(8.)).border_b_1().rounded_b(px(theme.radii().md))
                })
                .child(self.text(i, all, &theme, cx))
                .into_any_element(),
            Kind::Row { header } => div()
                .flex()
                .border_l_1()
                .border_t_1()
                .border_color(theme.border())
                .when(last, |d| d.border_b_1())
                .when(header, |d| d.bg(theme.muted()))
                .children(block.columns.iter().enumerate().map(|(n, share)| {
                    let cell = block.cells.get(n).cloned().unwrap_or(0..0);
                    let text = self.text(i, cell, &theme, cx);
                    text.w(relative(*share))
                        .min_w_0()
                        .px(px(8.))
                        .py(px(3.))
                        .border_r_1()
                        .border_color(theme.border())
                }))
                .into_any_element(),
            Kind::Text | Kind::Title(_) => self.text(i, all, &theme, cx).into_any_element(),
        };
        let body = match block.task {
            Some(done) => div()
                .flex()
                .child(checkbox(done, &theme))
                .child(div().flex_1().min_w_0().child(body))
                .into_any_element(),
            None => body,
        };
        // Blocks of one run touch; tight list items sit close; the rest get a paragraph gap.
        let next = self.blocks.get(i + 1);
        let gap = if !last && matches!(kind, Kind::Code | Kind::FrontMatter | Kind::Row { .. }) {
            0.
        } else if block.tight && next.is_some_and(|b| b.tight) {
            base * 0.25
        } else {
            10.
        };
        // The gap goes inside the quotes that continue below, so their borders do not break.
        let shared = next.map_or(0, |b| usize::from(b.joined));
        let mut body = div().child(body);
        for (level, callout) in block.quotes.iter().enumerate().rev() {
            if level + 1 == shared {
                body = body.pb(px(gap));
            }
            let opens = level >= usize::from(block.joined);
            body = div().child(
                div()
                    .pl(px(12.))
                    .border_l(px(3.))
                    .border_color(callout_colors(*callout, &theme).0)
                    .when(opens, |d| d.pt(px(3.)))
                    .when(level >= shared, |d| d.pb(px(3.)))
                    .child(body),
            );
        }
        let flush = self.flush;
        let outside = if shared == 0 && !(flush && next.is_none()) {
            gap
        } else {
            0.
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .when(!flush, |d| d.px(px(PAD)))
            .pb(px(outside))
            .when(i == 0 && !flush, |d| d.pt(px(16.)))
            .child(
                div()
                    .w_full()
                    .max_w(px(MEASURE))
                    .pl(px(f32::from(block.indent) * 20.))
                    .child(body),
            )
            .into_any_element()
    }
}
