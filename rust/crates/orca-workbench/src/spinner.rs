use gpui::{
    App, Context, EntityId, Global, IntoElement, ParentElement, Render, Styled, Window, canvas, div,
};
use orca_ui::store::AppStore;
use std::{collections::HashSet, time::Duration};

#[derive(Default)]
struct Clock {
    visible: HashSet<EntityId>,
    frame: usize,
}
impl Global for Clock {}

pub(crate) struct Spinner;

impl Render for Spinner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = cx.entity_id();
        let frame = cx.default_global::<Clock>().frame;
        div().child(["◐", "◓", "◑", "◒"][frame % 4]).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        schedule(id, cx);
                    }
                },
            )
            .absolute()
            .size_full(),
        )
    }
}

fn schedule(id: EntityId, cx: &mut App) {
    if cx
        .try_global::<AppStore>()
        .is_some_and(|s| *s.reduced_motion.read(cx))
    {
        return;
    }
    let clock = cx.default_global::<Clock>();
    let start = clock.visible.is_empty();
    clock.visible.insert(id);
    if start {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(666))
                .await;
            cx.update(|cx| {
                let clock = cx.default_global::<Clock>();
                clock.frame = clock.frame.wrapping_add(1);
                for id in std::mem::take(&mut clock.visible) {
                    cx.notify(id);
                }
            });
        })
        .detach();
    }
}
