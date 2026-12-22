use super::*;
impl Review {
    pub fn benchmark(root: String, paths: Vec<(String, bool)>, cx: &mut Context<Self>) -> Self {
        let mut review = Self::new(
            Target {
                root,
                paths,
                ..Default::default()
            },
            cx,
        );
        review.watch(cx);
        review.reload(None, cx);
        review
    }
    pub fn progress(&self) -> (bool, bool, usize) {
        (
            self.rows
                .iter()
                .any(|(_, row)| matches!(row, Row::Code(..))),
            !self.busy,
            self.rows.len(),
        )
    }
    pub fn sample_comment(&mut self, cx: &mut Context<Self>) {
        self.comments.clear();
        self.comments.push(json!({"filePath":self.docs[0].path,"source":"diff","lineNumber":1,"body":"Can we keep the retry limit configurable?"}));
        self.fixture_mode("comment", cx)
    }
}
