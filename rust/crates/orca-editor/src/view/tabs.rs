use super::*;
use orca_ui::text_field::FieldLayout;

#[derive(Clone, Default)]
pub(super) struct Tabs(Vec<(usize, usize)>);
impl Tabs {
    pub fn display(&self, byte: usize) -> usize {
        let i = self.0.partition_point(|&(source, _)| source <= byte);
        if i == 0 {
            return byte;
        }
        let (s, d) = self.0[i - 1];
        d + byte - s
    }
    pub fn source(&self, byte: usize) -> usize {
        let i = self.0.partition_point(|&(_, display)| display <= byte);
        let mut pos = byte;
        if i > 0 {
            let (s, d) = self.0[i - 1];
            pos = s + (byte - d);
        }
        if let Some(&(next, _)) = self.0.get(i) {
            pos = pos.min(next - 1);
        }
        pos
    }
    pub fn expand(
        &mut self,
        start: usize,
        text: String,
        width: usize,
        runs: &mut [TextRun],
    ) -> String {
        if !text.contains('\t') {
            return text;
        }
        let mut output = String::new();
        let mut col = 0;
        let mut run_start = 0;
        let base = self.display(start);
        for run in runs {
            let end = run_start + run.len;
            let before = output.len();
            for (i, c) in text[run_start..end].char_indices() {
                if c == '\t' {
                    let count = width - col % width;
                    output.extend(std::iter::repeat_n(' ', count));
                    col += count;
                    self.0
                        .push((start + run_start + i + 1, base + output.len()));
                } else {
                    output.push(c);
                    col += 1;
                }
            }
            run.len = output.len() - before;
            run_start = end;
        }
        output
    }
}

#[derive(Clone)]
pub(super) struct DocumentLayout {
    pub field: FieldLayout,
    pub tabs: Tabs,
}
impl std::ops::Deref for DocumentLayout {
    type Target = FieldLayout;
    fn deref(&self) -> &FieldLayout {
        &self.field
    }
}
impl std::ops::DerefMut for DocumentLayout {
    fn deref_mut(&mut self) -> &mut FieldLayout {
        &mut self.field
    }
}
impl DocumentLayout {
    pub fn point_for_byte(&self, byte: usize) -> Point<Pixels> {
        self.field.point_for_byte(self.tabs.display(byte))
    }
    pub fn byte_index_for_point(&self, p: Point<Pixels>) -> usize {
        self.tabs.source(self.field.byte_index_for_point(p))
    }
    pub fn visual_row_bounds_for_byte(&self, byte: usize) -> Option<(usize, usize)> {
        let (a, b) = self
            .field
            .visual_row_bounds_for_byte(self.tabs.display(byte))?;
        Some((self.tabs.source(a), self.tabs.source(b)))
    }
    pub fn visual_move_vertical(
        &self,
        byte: usize,
        down: bool,
        goal: Option<Pixels>,
    ) -> Option<(usize, Pixels)> {
        let (b, x) = self
            .field
            .visual_move_vertical(self.tabs.display(byte), down, goal)?;
        Some((self.tabs.source(b), x))
    }
    pub fn bounds_for_bytes(&self, r: Range<usize>) -> Bounds<Pixels> {
        self.field.bounds_for_bytes(self.range(r))
    }
    pub fn range(&self, r: Range<usize>) -> Range<usize> {
        self.tabs.display(r.start)..self.tabs.display(r.end)
    }
}
