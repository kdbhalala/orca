//! The Checks tab: the review for the selected branch, read only while the tab is shown in the
//! window in use. Outlives the right sidebar so pacing and rate limits survive workspace switches.

mod view;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Subscription, Task};
use orca_git::GitRunner;
use orca_git::review::{
    Branch, BranchReview, Client, Host, LocalError, MergeMethod, NewReview, Provider, Review,
    ReviewError, Schedule, Ticket, provider_for_host, read_branch,
};
use orca_git::source_control::{Action, SourceControl};
use orca_ui::primitives::InputDensity;
use orca_ui::{TextField, TextFieldEvent};
use tokio_util::sync::CancellationToken;

/// Where the selected workspace lives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    Folder,
    /// A host neither CLI can be run on yet; never queried with this computer's account.
    Remote(&'static str),
    Local(PathBuf),
}

#[derive(Clone)]
pub(crate) enum Loaded {
    Local(LocalError),
    /// The repository read failed; the branch is known.
    Failed(ReviewError, Provider),
    Review(Box<Branch>, Box<BranchReview>, Provider),
}

/// What a custom host turned out to be.
type Detected = (Provider, Host);

/// Epoch seconds until which GitHub and GitLab, in that order, refuse reads.
type Limits = [u64; 2];

fn slot(provider: Provider) -> usize {
    usize::from(provider == Provider::GitLab)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Title,
    Body,
    Base,
}

pub(crate) struct Form {
    pub review: NewReview,
    pub field: Field,
    pub fields: [Entity<TextField>; 3],
    _subs: Vec<Subscription>,
    pub return_focus: Option<FocusHandle>,
    pub window: Option<gpui::AnyWindowHandle>,
}

impl Field {
    const fn index(self) -> usize {
        match self {
            Self::Title => 0,
            Self::Body => 1,
            Self::Base => 2,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Write {
    Create(Branch, NewReview, Provider),
    Ready(Review),
    Rerun(Review),
    Merge(Review, MergeMethod),
    Push(Branch),
}

impl Write {
    fn label(&self) -> &'static str {
        match self {
            Self::Create(..) => "Creating…",
            Self::Ready(_) => "Marking ready…",
            Self::Rerun(_) => "Rerunning…",
            Self::Merge(..) => "Merging…",
            Self::Push(_) => "Pushing…",
        }
    }
}

/// The last argument holds the confirmation's warning lines.
pub type OnMerge = Rc<dyn Fn(Review, MergeMethod, Vec<String>, &mut App)>;
pub type OnCloseForm = Rc<dyn Fn(Option<FocusHandle>, &mut gpui::Window, &mut App)>;

pub struct ChecksPanel {
    pub(crate) target: Target,
    pub(crate) loaded: Option<Loaded>,
    pub(crate) form: Option<Form>,
    pub(crate) busy: Option<&'static str>,
    /// Why the last write failed; stays until the next write, refresh or workspace.
    pub(crate) notice: Option<String>,
    /// A passing failure while an older review stays on screen.
    pub(crate) stale: Option<String>,
    pub(crate) on_merge: Option<OnMerge>,
    pub(crate) on_close_form: Option<OnCloseForm>,
    pub(crate) focus: Option<FocusHandle>,
    schedule: Schedule,
    seen: HashMap<PathBuf, (Duration, Loaded)>,
    /// Custom hosts the CLIs were asked about.
    hosts: HashMap<String, Detected>,
    limits: Limits,
    tab_open: bool,
    covered: bool,
    window_active: bool,
    timer: Option<Task<()>>,
    cancel: CancellationToken,
    started: Instant,
}

impl Default for ChecksPanel {
    fn default() -> Self {
        Self {
            target: Target::default(),
            loaded: None,
            form: None,
            busy: None,
            notice: None,
            stale: None,
            on_merge: None,
            on_close_form: None,
            focus: None,
            schedule: Schedule::default(),
            seen: HashMap::new(),
            hosts: HashMap::new(),
            limits: Limits::default(),
            tab_open: false,
            covered: false,
            window_active: false,
            timer: None,
            cancel: CancellationToken::new(),
            started: Instant::now(),
        }
    }
}

fn epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Git and the CLIs run off the UI thread, on a runtime that lives for one job.
fn block<T>(job: impl Future<Output = T>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|rt| rt.block_on(job))
        .map_err(|e| e.to_string())
}

impl ChecksPanel {
    pub fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        self.cancel.cancel();
        self.schedule.reset();
        self.schedule.unblock();
        self.form = None;
        self.notice = None;
        self.stale = None;
        self.loaded = None;
        if let Target::Local(root) = &target
            && let Some((at, loaded)) = self.seen.get(root)
        {
            self.schedule.resume(*at, pending(loaded));
            self.loaded = Some(loaded.clone());
        }
        self.target = target;
        self.pump(cx);
        cx.notify();
    }

    pub fn set_tab_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.tab_open != open {
            self.tab_open = open;
            self.pump(cx);
        }
    }

    /// Settings hide the sidebar.
    pub fn set_covered(&mut self, covered: bool, cx: &mut Context<Self>) {
        if self.covered != covered {
            self.covered = covered;
            self.pump(cx);
        }
    }

    pub fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.window_active != active {
            self.window_active = active;
            self.pump(cx);
        }
    }

    fn in_use(&self) -> bool {
        self.tab_open
            && !self.covered
            && self.window_active
            && matches!(self.target, Target::Local(_))
    }

    /// Reads now if due, otherwise sleeps until due. Hidden: no timer, no child process.
    fn pump(&mut self, cx: &mut Context<Self>) {
        self.timer = None;
        if !self.in_use() {
            self.cancel.cancel();
            self.schedule.cancel();
            return;
        }
        if self.busy.is_some() {
            return;
        }
        match self.schedule.delay(self.started.elapsed(), epoch()) {
            None => {}
            Some(Duration::ZERO) => self.fetch(cx),
            Some(wait) => {
                self.timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |panel, cx| panel.pump(cx));
                }));
            }
        }
    }

    /// The refresh button: skips the interval, never the rate limit.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        // The user may have signed in to a custom host since it was last asked about.
        self.hosts
            .retain(|_, (provider, _)| *provider != Provider::Unsupported);
        if self.busy.is_none() {
            self.cancel.cancel();
            self.schedule.invalidate();
            self.pump(cx);
            cx.notify();
        }
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let Target::Local(root) = self.target.clone() else {
            return;
        };
        let Some(ticket) = self.schedule.start(epoch()) else {
            return;
        };
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        let hosts = self.hosts.clone();
        let limits = self.limits;
        let cwd = root.clone();
        let job = cx.background_spawn(async move { block(load(cwd, hosts, limits, cancel)) });
        cx.spawn(async move |this, cx| {
            let done = job.await;
            let _ = this.update(cx, |panel, cx| panel.finish(ticket, root, done, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish(
        &mut self,
        ticket: Ticket,
        root: PathBuf,
        done: Result<(Loaded, Option<(String, Detected)>), String>,
        cx: &mut Context<Self>,
    ) {
        let (loaded, host) = done.unwrap_or_else(|_| {
            let error = ReviewError::Failed("Could not start the read.".into());
            (Loaded::Failed(error, Provider::GitHub), None)
        });
        self.hosts.extend(host);
        let result = match &loaded {
            Loaded::Failed(error, _) => Err(error.clone()),
            other => Ok(pending(other)),
        };
        let quota = match &loaded {
            Loaded::Review(_, data, _) => data.quota_resets_at,
            _ => None,
        };
        match &loaded {
            Loaded::Review(_, _, provider) => self.limits[slot(*provider)] = quota.unwrap_or(0),
            Loaded::Failed(ReviewError::RateLimited { resets_at }, provider) => {
                // GitLab does not say when; wait as long as the schedule does.
                self.limits[slot(*provider)] = resets_at.unwrap_or_else(|| epoch() + 15 * 60);
            }
            _ => {}
        }
        let now = self.started.elapsed();
        if !self.schedule.finish(ticket, now, epoch(), &result, quota) {
            return;
        }
        // A passing failure keeps the last review on screen, with the error above it.
        let shown =
            matches!(&self.loaded, Some(Loaded::Review(_, data, _)) if data.review.is_some());
        match &loaded {
            Loaded::Failed(
                error @ (ReviewError::Offline
                | ReviewError::TimedOut
                | ReviewError::RateLimited { .. }
                | ReviewError::Failed(_)),
                provider,
            ) if shown => self.stale = Some(error.message(*provider)),
            _ => {
                self.stale = None;
                self.seen.insert(root, (now, loaded.clone()));
                self.loaded = Some(loaded);
            }
        }
        self.pump(cx);
        cx.notify();
    }

    /// Runs one write, once. Whatever happens the state is read again before anything else.
    pub(crate) fn write(&mut self, write: Write, cx: &mut Context<Self>) {
        let Target::Local(root) = self.target.clone() else {
            return;
        };
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(write.label());
        self.notice = None;
        self.cancel.cancel();
        self.schedule.invalidate();
        self.seen.remove(&root);
        let creating = matches!(write, Write::Create(..));
        let cwd = root.clone();
        let job = cx.background_spawn(async move { block(perform(cwd, write)) });
        cx.spawn(async move |this, cx| {
            let result = job.await.and_then(|r| r);
            let _ = this.update(cx, |panel, cx| {
                panel.busy = None;
                panel.schedule.invalidate();
                if panel.target == Target::Local(root) {
                    match result {
                        Ok(()) if creating => panel.close_form(None, cx),
                        Ok(()) => {}
                        Err(error) => panel.notice = Some(error),
                    }
                }
                panel.pump(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The confirm dialog's accept. Merges only what the dialog described: same review, commit and
    /// base, still mergeable, same warnings.
    pub(crate) fn merge(
        &mut self,
        review: Review,
        method: MergeMethod,
        warnings: &[String],
        cx: &mut Context<Self>,
    ) {
        let current = matches!(&self.loaded, Some(Loaded::Review(branch, data, _))
            if data.review.as_ref().is_some_and(|r| r.number == review.number
                && r.repo == review.repo
                && r.head_oid == review.head_oid
                && r.base == review.base
                && r.merge_blocker().is_none()
                && r.merge_warnings(branch.pushed) == warnings));
        if current {
            self.write(Write::Merge(review, method), cx);
        } else {
            self.notice = Some("The review changed. Check it, then merge again.".into());
            cx.notify();
        }
    }

    /// Typed or pasted text for the focused field of the new review.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let target = form.fields[form.field.index()].clone();
        target.update(cx, |f, cx| f.paste_text(text, cx));
    }

    /// Returns the currently focused PR form text field entity (for IME/tests).
    #[must_use]
    pub fn focused_form_field(&self) -> Option<Entity<TextField>> {
        self.form
            .as_ref()
            .map(|form| form.fields[form.field.index()].clone())
    }

    pub(crate) fn close_form(&mut self, window: Option<&mut gpui::Window>, cx: &mut Context<Self>) {
        let Some(form) = self.form.take() else {
            return;
        };
        let target = form.return_focus.filter(|h| self.focus.as_ref() != Some(h));
        let on_close = self.on_close_form.clone();
        let fallback = self.focus.clone();
        let apply = move |w: &mut gpui::Window, cx: &mut App| {
            if let Some(cb) = &on_close {
                cb(target, w, cx);
            } else if let Some(h) = target.or(fallback) {
                w.focus(&h, cx);
            }
        };
        if let Some(w) = window {
            apply(w, cx);
        } else if let Some(handle) = form.window {
            let _ = cx.update_window(handle, |_, w, cx| {
                apply(w, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn open_form(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if let Some(Loaded::Review(branch, data, _)) = &self.loaded {
            let review = NewReview {
                title: branch.subject.clone(),
                body: String::new(),
                base: data.default_branch.clone(),
                draft: false,
            };
            let return_focus = window.focused(cx);
            let form_window = Some(window.window_handle());
            let title_field = cx.new(|cx| {
                TextField::new("Title", cx)
                    .with_value(&review.title)
                    .density(InputDensity::Compact)
            });
            orca_ui::text_field::focus_field(&title_field, window, cx);
            let body_field = cx.new(|cx| {
                TextField::new("Description", cx)
                    .with_value(&review.body)
                    .density(InputDensity::Compact)
                    .multiline(true)
            });
            let base_field = cx.new(|cx| {
                TextField::new("Base branch", cx)
                    .with_value(&review.base)
                    .density(InputDensity::Compact)
            });
            let mut subs = Vec::with_capacity(3);
            for (kind, entity) in [
                (Field::Title, &title_field),
                (Field::Body, &body_field),
                (Field::Base, &base_field),
            ] {
                subs.push(
                    cx.subscribe(entity, move |panel, _, event: &TextFieldEvent, cx| {
                        let Some(form) = &mut panel.form else {
                            return;
                        };
                        match event {
                            TextFieldEvent::Changed(next) => {
                                match kind {
                                    Field::Title => form.review.title.clone_from(next),
                                    Field::Body => form.review.body.clone_from(next),
                                    Field::Base => form.review.base.clone_from(next),
                                }
                                cx.notify();
                            }
                            TextFieldEvent::Focused => {
                                form.field = kind;
                                cx.notify();
                            }
                            TextFieldEvent::Submit | TextFieldEvent::Cancel => {}
                        }
                    }),
                );
            }
            self.form = Some(Form {
                review,
                field: Field::Title,
                fields: [title_field, body_field, base_field],
                _subs: subs,
                return_focus,
                window: form_window,
            });
            cx.notify();
        }
    }

    /// Review title and check names on screen, for journeys.
    #[cfg(feature = "gate")]
    #[must_use]
    pub fn gate_text(&self) -> String {
        let mut out = format!("busy={:?} notice={:?}\n", self.busy, self.notice);
        out.push_str(&format!("stale={:?}\n", self.stale));
        match &self.loaded {
            None => out.push_str("loading\n"),
            Some(Loaded::Local(e)) => out.push_str(&format!("{e}\n")),
            Some(Loaded::Failed(e, p)) => out.push_str(&format!("{}\n", e.message(*p))),
            Some(Loaded::Review(branch, data, _)) => match &data.review {
                None => out.push_str("no review\n"),
                Some(r) => {
                    out.push_str(&format!("pushed={}\n", branch.pushed));
                    out.push_str(&format!("{} {} {:?}\n", r.label(), r.title, r.state));
                    for check in &r.checks {
                        out.push_str(&format!("check {:?} {}\n", check.status, check.name));
                    }
                }
            },
        }
        out
    }
}

// Input sanitization is now shared via `orca_ui::sanitize_input`.

fn pending(loaded: &Loaded) -> bool {
    matches!(loaded, Loaded::Review(_, data, _)
        if data.review.as_ref().is_some_and(Review::checks_pending))
}

/// Asks `gh`, then `glab`, whether it is configured for the branch's custom host.
async fn detect(
    runner: &GitRunner,
    root: &std::path::Path,
    branch: &Branch,
    cancel: &CancellationToken,
) -> Result<Detected, (ReviewError, Provider)> {
    let mut client = Client::new(runner, root);
    client.cancel = cancel.clone();
    let gh_missing = match client.knows_host(&branch.head_repo.host).await {
        Ok(true) => return Ok((Provider::GitHub, Host::default())),
        Ok(false) => false,
        Err(ReviewError::CliMissing) => true,
        Err(error) => return Err((error, Provider::GitHub)),
    };
    let client = client.for_provider(Provider::GitLab);
    match client.gitlab_host(&branch.head_repo).await {
        Ok(Some(host)) => Ok((Provider::GitLab, host)),
        Ok(None) | Err(ReviewError::CliMissing) if gh_missing => {
            Err((ReviewError::CliMissing, Provider::GitHub))
        }
        Ok(None) | Err(ReviewError::CliMissing) => Ok((Provider::Unsupported, Host::default())),
        Err(error) => Err((error, Provider::GitLab)),
    }
}

async fn load(
    root: PathBuf,
    hosts: HashMap<String, Detected>,
    limits: Limits,
    cancel: CancellationToken,
) -> (Loaded, Option<(String, Detected)>) {
    let runner = GitRunner::default();
    let mut branch = match read_branch(&runner, &root).await {
        Ok(branch) => branch,
        Err(error) => return (Loaded::Local(error), None),
    };
    let key = branch.head_repo.web_host();
    let mut asked = None;
    let (provider, host) = match provider_for_host(&branch.head_repo.host) {
        Provider::AskCli => match hosts.get(&key) {
            Some(known) => known.clone(),
            None => match detect(&runner, &root, &branch, &cancel).await {
                Ok(found) => {
                    asked = Some((key, found.clone()));
                    found
                }
                Err((error, provider)) => return (Loaded::Failed(error, provider), None),
            },
        },
        provider => (provider, Host::default()),
    };
    if provider == Provider::Unsupported {
        return (Loaded::Failed(ReviewError::Unsupported, provider), asked);
    }
    let resets_at = limits[slot(provider)];
    if resets_at > epoch() {
        let error = ReviewError::RateLimited {
            resets_at: Some(resets_at),
        };
        return (Loaded::Failed(error, provider), asked);
    }
    // GitHub ignores ports: `gh` is addressed by host name.
    if provider == Provider::GitLab {
        branch.head_repo = host.apply(branch.head_repo);
        branch.candidates = branch
            .candidates
            .into_iter()
            .map(|repo| host.apply(repo))
            .collect();
    }
    let mut client = Client::new(&runner, &root).for_provider(provider);
    client.cancel = cancel;
    match client.read(&branch).await {
        Ok(data) => (Loaded::Review(branch.into(), data.into(), provider), asked),
        Err(error) => (Loaded::Failed(error, provider), asked),
    }
}

async fn perform(root: PathBuf, write: Write) -> Result<(), String> {
    let runner = GitRunner::default();
    let provider = match &write {
        Write::Create(_, _, provider) => *provider,
        Write::Ready(review) | Write::Rerun(review) | Write::Merge(review, _) => review.provider,
        Write::Push(_) => Provider::GitHub,
    };
    let client = Client::new(&runner, &root).for_provider(provider);
    let result = match &write {
        Write::Create(branch, new, _) => client.create(branch, new).await,
        Write::Ready(review) => client.mark_ready(review).await,
        Write::Rerun(review) => client.rerun_failed(review).await,
        Write::Merge(review, method) => client.merge(review, *method).await,
        Write::Push(branch) => {
            return SourceControl::new(&runner, &root)
                .execute(Action::Publish {
                    remote: &branch.head_remote,
                    branch: &branch.name,
                })
                .await
                .map(drop)
                .map_err(|_| "Push failed. Pull or check the remote, then try again.".into());
        }
    };
    result.map_err(|error| match error {
        ReviewError::TimedOut => format!(
            "{} did not answer. The state was read again; check it before retrying.",
            if provider == Provider::GitLab {
                "GitLab"
            } else {
                "GitHub"
            }
        ),
        other => other.message(provider),
    })
}

#[cfg(test)]
mod tests {
    use orca_ui::{MAX_MULTILINE_PASTE_BYTES, MAX_SINGLE_LINE_PASTE_BYTES, sanitize_input};

    #[test]
    fn only_the_description_keeps_line_breaks() {
        let pasted = "a\r\nb\tc\u{1b}[0m\u{7}";
        assert_eq!(
            sanitize_input(pasted, true, MAX_MULTILINE_PASTE_BYTES),
            "a\nb\tc[0m"
        );
        assert_eq!(
            sanitize_input(pasted, false, MAX_SINGLE_LINE_PASTE_BYTES),
            "abc[0m"
        );
    }
}
