use super::*;
impl Line {
    fn parts(self, width: usize) -> Vec<Self> {
        if self.text.len() <= width {
            return vec![self];
        }
        let mut parts = vec![];
        let mut start = 0;
        while start < self.text.len() {
            let end = self
                .text
                .ceil_char_boundary((start + width).min(self.text.len()));
            let mut part = self.clone();
            part.offset = start;
            part.colors = Default::default();
            part.text = self.text[start..end].into();
            part.marks = self
                .marks
                .iter()
                .filter_map(|m| {
                    let r = m.start.max(start)..m.end.min(end);
                    (!r.is_empty()).then(|| r.start - start..r.end - start)
                })
                .collect();
            parts.push(part);
            start = end;
        }
        parts
    }
}
impl Review {
    pub(super) fn wrap_rows(&mut self) {
        let cols = self.columns();
        self.longest = 0;
        if !self.wrap {
            for (_, row) in &self.rows {
                if let Row::Code(a, b) = row {
                    for l in a.iter().chain(b) {
                        self.longest = self.longest.max(l.text.len());
                    }
                }
            }
            return;
        }
        let mut output = Vec::with_capacity(self.rows.len());
        for (id, row) in self.rows.drain(..) {
            if let Row::Code(a, b) = row {
                if a.iter().chain(&b).all(|l| l.text.len() <= cols) {
                    output.push((id, Row::Code(a, b)));
                    continue;
                }
                let mut a = a.into_iter().flat_map(|l| l.parts(cols)).peekable();
                let mut b = b.into_iter().flat_map(|l| l.parts(cols)).peekable();
                while a.peek().is_some() || b.peek().is_some() {
                    output.push((id, Row::Code(a.next(), b.next())))
                }
            } else {
                output.push((id, row))
            }
        }
        self.rows = output;
    }
    pub(super) fn columns(&self) -> usize {
        let w = self.width.get();
        (if self.side {
            (w / 2. - 95.) / 8.
        } else {
            (w - 148.) / 8.
        })
        .max(12.) as usize
    }
    pub(super) fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(18.));
        let dx = if event.modifiers.shift && delta.x == px(0.) {
            delta.y
        } else {
            delta.x
        };
        if !self.wrap && dx != px(0.) {
            let limit = self.longest.saturating_sub(self.columns()) as f32 * 8.;
            self.horizontal = (self.horizontal - f32::from(dx)).clamp(0., limit);
            cx.notify()
        }
    }
}
impl Review {
    pub(super) fn visible_text(&self, line: &Line) -> (Option<Line>, usize) {
        if line.text.len() <= 10000 {
            return (None, 0);
        }
        let start = line
            .text
            .floor_char_boundary(((self.horizontal / 8.) as usize).min(line.text.len()));
        let end = line
            .text
            .ceil_char_boundary((start + 2048).min(line.text.len()));
        let mut part = line.clone();
        part.text = line.text[start..end].into();
        part.colors = Arc::new(std::sync::OnceLock::from(Vec::new()));
        part.marks.clear();
        (Some(part), start)
    }
}
