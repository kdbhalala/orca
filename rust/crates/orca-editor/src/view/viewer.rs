//! The image tab: fit, zoom, pan and GIF playback.

use super::*;
use crate::picture::Picture;
use gpui::prelude::FluentBuilder;
use std::{cell::Cell, rc::Rc, time::Duration};

#[derive(Default)]
pub(super) struct Viewer {
    pub picture: Option<Picture>,
    /// `None` fits the pane.
    zoom: Option<f32>,
    fitted: Rc<Cell<f32>>,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    frame: usize,
    load: Option<Task<()>>,
    play: Option<Task<()>>,
}

impl Editor {
    pub(super) fn load_picture(&mut self, cx: &mut Context<Self>) {
        let storage = self.storage.clone();
        // An SVG being edited shows the unsaved text.
        let edited = self.buffer.as_ref().map(Buffer::bytes);
        self.viewer.load = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = match edited {
                        Some(bytes) => bytes,
                        None => storage.read_file(storage.path().ok_or("No file")?)?,
                    };
                    picture::decode(&bytes, true)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(old) = this.viewer.picture.take() {
                    cx.drop_image(old.image, None)
                }
                this.viewer.frame = 0;
                this.viewer.play = None;
                match result {
                    Ok(picture) => {
                        this.viewer.picture = Some(picture);
                        this.error.clear();
                        this.play(cx);
                    }
                    Err(e) => this.error = e,
                }
                cx.notify()
            });
        }));
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.viewer.picture.as_ref().map(|p| p.image.clone()) else {
            return;
        };
        if image.frame_count() < 2 {
            return;
        }
        self.viewer.play = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(frame) = this.update(cx, |this, _| this.viewer.frame) else {
                    return;
                };
                let delay = Duration::from(image.delay(frame)).max(Duration::from_millis(20));
                cx.background_executor().timer(delay).await;
                let next = (frame + 1) % image.frame_count();
                let _ = this.update(cx, |this, cx| {
                    this.viewer.frame = next;
                    cx.notify()
                });
            }
        }));
    }

    /// Pixel size of the shown image.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        self.viewer.picture.as_ref().map(|p| (p.width, p.height))
    }

    /// Zero fits the pane again.
    pub(super) fn zoom(&mut self, factor: f32) {
        if factor == 0. {
            self.viewer.zoom = None;
            self.viewer.pan = Point::default()
        } else {
            let from = self.viewer.zoom.unwrap_or(self.viewer.fitted.get());
            self.viewer.zoom = Some((from * factor).clamp(0.01, 32.));
        }
    }

    pub(super) fn actual_size(&mut self) {
        self.viewer.zoom = Some(1.);
        self.viewer.pan = Point::default();
    }

    pub(super) fn picture_view(&self, cx: &mut Context<Self>) -> Div {
        let root = div().flex().flex_col().flex_1().size_full().gap(px(6.));
        let Some(p) = &self.viewer.picture else {
            return root;
        };
        let image = p.image.clone();
        let frame = self.viewer.frame.min(image.frame_count() - 1);
        let (pan, zoom) = (self.viewer.pan, self.viewer.zoom);
        let fitted = self.viewer.fitted.clone();
        let (width, height) = (p.width as f32, p.height as f32);
        let scale = zoom.unwrap_or(fitted.get());
        root.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(self.button("Fit", cx))
                .child(self.button("100%", cx))
                .child(self.button("−", cx))
                .child(self.button("+", cx))
                .child(format!("{} × {} px   {} bytes", p.width, p.height, p.bytes))
                .when(scale > 0., |d| d.child(format!("{:.0}%", scale * 100.))),
        )
        .child(
            div()
                .id("image-tab")
                .flex_1()
                .overflow_hidden()
                .cursor_grab()
                .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                    this.zoom((f32::from(e.delta.pixel_delta(px(16.)).y) / 300.).exp());
                    cx.notify()
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, _| {
                        this.viewer.drag = Some(e.position)
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if e.dragging()
                        && let Some(last) = this.viewer.drag.replace(e.position)
                    {
                        this.viewer.pan += e.position - last;
                        cx.notify()
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.viewer.drag = None),
                )
                .child(
                    canvas(
                        move |bounds, window, _| {
                            let fit = (f32::from(bounds.size.width) / width)
                                .min(f32::from(bounds.size.height) / height)
                                .min(1.);
                            // The percentage above is drawn before the pane is measured.
                            if (fitted.replace(fit) - fit).abs() > f32::EPSILON {
                                window.request_animation_frame();
                            }
                            let z = zoom.unwrap_or(fit);
                            let size = size(px(width * z), px(height * z));
                            let origin =
                                bounds.center() - point(size.width / 2., size.height / 2.) + pan;
                            Bounds::new(origin, size)
                        },
                        move |clip, target, window, _| {
                            window.with_content_mask(Some(ContentMask { bounds: clip }), |w| {
                                let _ = w.paint_image(
                                    target,
                                    target,
                                    Corners::default(),
                                    image,
                                    frame,
                                    false,
                                );
                            })
                        },
                    )
                    .size_full(),
                ),
        )
    }
}
