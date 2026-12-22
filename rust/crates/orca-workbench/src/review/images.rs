use super::*;
use orca_editor::picture::{self, MAX_BYTES, Picture};
use orca_git::{GitCommand, GitRunner};
use orca_ssh::exec_wrap::quote_posix_shell as quote;
use std::path::Path;

type Pane = Result<Picture, &'static str>;
#[derive(Default)]
pub(super) struct Images {
    pub(super) index: Option<usize>,
    task: Option<Task<()>>,
    pair: Option<[Pane; 2]>,
}

pub(super) fn supported(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| picture::supported(&s.to_ascii_lowercase()))
}
impl Target {
    fn blob(&self, spec: String) -> Option<Vec<u8>> {
        let rt = crate::catalog::runtime().ok()?;
        if self.host.is_some() {
            let s = quote(&spec);
            return rt.block_on(self.ssh(&format!("size=$(git cat-file -s {s}) && test \"$size\" -le {MAX_BYTES} && git cat-file blob {s}"))).ok();
        }
        let out = rt
            .block_on(GitRunner::default().run(
                GitCommand::new(&self.root, ["cat-file", "blob", &spec]).max_stdout(MAX_BYTES),
            ))
            .ok()?;
        (out.success() && !out.truncated).then_some(out.stdout)
    }
}
fn decode(bytes: Option<Vec<u8>>) -> Pane {
    let bytes = bytes.ok_or("No preview")?;
    if bytes.starts_with(b"version https://git-lfs.github.com/spec/v1") {
        return Err("Git LFS pointer");
    }
    picture::decode(&bytes, false).map_err(|_| "Image preview unavailable")
}
impl Images {
    #[cfg(feature = "gate")]
    pub(super) fn ready(&self) -> bool {
        self.pair
            .as_ref()
            .is_some_and(|pair| pair.iter().any(Result::is_ok))
    }

    pub(super) fn clear(&mut self, cx: &mut App) {
        self.task = None;
        if let Some(pair) = self.pair.take() {
            for pic in pair.into_iter().flatten() {
                cx.drop_image(pic.image, None)
            }
        }
    }
    pub(super) fn render(&self, side: bool) -> Div {
        let mut row = div()
            .flex()
            .h(relative(0.65))
            .gap(px(8.))
            .p(px(8.))
            .when(!side, |d| d.flex_col());
        let Some(pair) = &self.pair else {
            return row.child("Loading images…");
        };
        for (label, pane) in ["Before", "After"].into_iter().zip(pair) {
            let col = div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.));
            row = row.child(match pane {
                Ok(p) => col
                    .child(format!(
                        "{label}   {} × {} px   {} bytes",
                        p.width, p.height, p.bytes
                    ))
                    .child(
                        img(p.image.clone())
                            .object_fit(ObjectFit::Contain)
                            .w_full()
                            .flex_1()
                            .min_h_0(),
                    ),
                Err(message) => col.child(label).child(*message),
            })
        }
        row
    }
}
impl Review {
    pub(super) fn show_image(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        self.images.clear(cx);
        self.images.index = i;
        cx.notify();
        let Some((path, staged)) = i.and_then(|i| self.target.paths.get(i)).cloned() else {
            return;
        };
        let target = self.target.clone();
        let job = cx.background_spawn(async move {
            let old = decode(target.blob(format!("{}:{path}", if staged { "HEAD" } else { "" })));
            let new = decode(if staged {
                target.blob(format!(":{path}"))
            } else {
                target.snapshot(&path).ok()
            });
            [old, new]
        });
        self.images.task = Some(cx.spawn(async move |weak, cx| {
            let pair = job.await;
            let _ = weak.update(cx, |v, cx| {
                v.images.pair = Some(pair);
                cx.notify()
            });
        }));
    }
}
