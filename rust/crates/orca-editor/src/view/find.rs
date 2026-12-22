//! Find, replace, go to line and add-next-occurrence.

use super::*;

/// Below this, matching runs on the UI thread; above it, in the background.
const INLINE_BYTES: usize = 256 * 1024;

/// What a set of matches was computed from.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Query {
    revision: u64,
    text: String,
    regex: bool,
    case: bool,
}

impl Query {
    fn compile(&self) -> Result<regex::Regex, regex::Error> {
        let pattern = if self.regex {
            self.text.clone()
        } else {
            regex::escape(&self.text)
        };
        regex::RegexBuilder::new(&pattern)
            .case_insensitive(!self.case)
            .build()
    }

    /// Byte ranges of every match; an invalid pattern matches nothing.
    fn run(&self, text: &ropey::Rope) -> Vec<Range<usize>> {
        self.compile().map_or_else(
            |_| Vec::new(),
            |re| re.find_iter(&text.to_string()).map(|m| m.range()).collect(),
        )
    }
}

impl Editor {
    fn current_query(&self) -> Option<Query> {
        let b = self.buffer.as_ref()?;
        (!self.query.is_empty()).then(|| Query {
            revision: b.state.revision,
            text: self.query.clone(),
            regex: self.regex,
            case: self.case,
        })
    }

    fn store(&mut self, query: Query, matches: Vec<Range<usize>>) {
        self.matches = matches;
        self.matched = Some(query);
        self.matching = None;
    }

    /// Keeps the highlighted matches current. Old ones stay until the new ones arrive.
    pub(super) fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.find.and(self.current_query()) else {
            self.matches.clear();
            self.matched = None;
            self.matching = None;
            return;
        };
        if self.matched.as_ref() == Some(&query)
            || self.matching.as_ref().is_some_and(|(q, _)| *q == query)
        {
            return;
        }
        let Some(b) = &self.buffer else { return };
        let rope = b.text().clone();
        if rope.len_bytes() <= INLINE_BYTES {
            let matches = query.run(&rope);
            return self.store(query, matches);
        }
        let wanted = query.clone();
        let task = cx.spawn(async move |this, cx| {
            // Coalesces fast typing into one search.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            let job = query.clone();
            let matches = cx
                .background_executor()
                .spawn(async move { job.run(&rope) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.store(query, matches);
                cx.notify();
            });
        });
        self.matching = Some((wanted, task));
    }

    fn fresh_matches(&mut self) {
        if let (Some(query), Some(b)) = (self.current_query(), &self.buffer)
            && self.matched.as_ref() != Some(&query)
        {
            let matches = query.run(b.text());
            self.store(query, matches);
        }
    }

    /// Selects the next or previous match, wrapping around.
    pub(super) fn find_next(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(query) = self.current_query() else {
            return;
        };
        if let Err(e) = query.compile() {
            self.error = e.to_string();
            return;
        }
        self.fresh_matches();
        let Some(b) = &mut self.buffer else { return };
        let selection = b.state.selections[0].clone();
        let rope = b.text();
        let found = if back {
            let at = rope.char_to_byte(selection.start);
            let n = self.matches.partition_point(|m| m.start < at);
            self.matches[..n].last().or(self.matches.last())
        } else {
            let at = rope.char_to_byte(selection.end);
            let n = self.matches.partition_point(|m| m.start < at);
            self.matches.get(n).or(self.matches.first())
        };
        let Some(m) = found else {
            self.error = "No matches".into();
            return;
        };
        let (start, end) = (rope.byte_to_char(m.start), rope.byte_to_char(m.end));
        self.error.clear();
        b.select_cursors(vec![(start, end)]);
        self.reveal = Some((end, true));
        cx.notify();
    }

    pub(super) fn replace_all(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.current_query() else {
            return;
        };
        let re = match query.compile() {
            Ok(re) => re,
            Err(e) => {
                self.error = e.to_string();
                return;
            }
        };
        let Some(b) = &mut self.buffer else { return };
        let old = b.text().to_string();
        let new = if self.regex {
            re.replace_all(&old, self.replacement.as_str())
        } else {
            re.replace_all(&old, regex::NoExpand(&self.replacement))
        };
        self.error.clear();
        if new != old {
            let caret = b.state.selections[0].start;
            b.select(std::iter::once(0..b.text().len_chars()).collect());
            b.insert(&new, false);
            let caret = caret.min(b.text().len_chars());
            b.select(std::iter::once(caret..caret).collect());
            self.edited(cx);
        }
    }

    /// Cmd/Ctrl-D: the word at each caret, then one more copy of it at a time.
    pub(super) fn add_next_occurrence(&mut self, cx: &mut Context<Self>) {
        let Some(b) = &mut self.buffer else { return };
        if b.state.selections.iter().all(Range::is_empty) {
            let words: Vec<Range<usize>> = b
                .state
                .selections
                .iter()
                .map(|r| {
                    let (start, end) = b.line_bounds_at(r.start);
                    let is_word = |i| {
                        let c = b.text().char(i);
                        c.is_alphanumeric() || c == '_'
                    };
                    if r.start < end && is_word(r.start) {
                        b.word_range_at(r.start)
                    } else if r.start > start && is_word(r.start - 1) {
                        b.word_range_at(r.start - 1)
                    } else {
                        r.clone()
                    }
                })
                .collect();
            self.occurrence = words.first().map(|w| (w.clone(), true));
            b.select(words);
            cx.notify();
            return;
        }
        let selected = b.state.selections.clone();
        // Started from a hand-made selection, matching ignores case and word edges.
        let (last, words) = self
            .occurrence
            .clone()
            .filter(|(r, _)| selected.contains(r))
            .or_else(|| selected.last().map(|r| (r.clone(), false)))
            .unwrap_or_default();
        let needle = b.text().slice(last.clone()).to_string();
        let Ok(re) = regex::RegexBuilder::new(&regex::escape(&needle))
            .case_insensitive(!words)
            .build()
        else {
            return;
        };
        let text = b.text().to_string();
        let from = b.text().char_to_byte(last.end);
        let found = re
            .find_iter(&text)
            .filter(|m| m.start() >= from)
            .chain(re.find_iter(&text).take_while(|m| m.start() < from))
            .map(|m| b.text().byte_to_char(m.start())..b.text().byte_to_char(m.end()))
            .find(|r| {
                !selected.iter().any(|s| s.start < r.end && r.start < s.end)
                    && (!words || b.word_range_at(r.start) == *r)
            });
        if let Some(found) = found {
            let mut cursors = b.cursors();
            cursors.push((found.start, found.end));
            b.select_cursors(cursors);
            self.reveal = Some((found.end, false));
            self.occurrence = Some((found, words));
            cx.notify();
        }
    }

    /// `line` or `line:column`, both starting at 1.
    pub(super) fn go_to_line(&mut self, input: &str, cx: &mut Context<Self>) {
        let mut parts = input.trim().split(':');
        let Some(Ok(line)) = parts.next().map(str::parse::<usize>) else {
            return;
        };
        let column = parts.next().and_then(|c| c.trim().parse::<usize>().ok());
        let Some(b) = &mut self.buffer else { return };
        let (start, end) = b.line_bounds(line.saturating_sub(1));
        let at = start
            .saturating_add(column.unwrap_or(1).saturating_sub(1))
            .min(end);
        b.select(std::iter::once(at..at).collect());
        self.goal.clear();
        self.reveal = Some((at, true));
        cx.notify();
    }
}
