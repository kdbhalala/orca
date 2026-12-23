//! State models for the right sidebar panels (Explorer, Source Control, Search, Ports).
//! Backed directly by `orca-fs` (T26/T27/T28) and `orca-git` (T21-T23), with
//! zero git assumptions for folder workspaces and synthetic demo fixtures for screenshots.

use orca_git::source_control::{Operation, operation};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use gpui::SharedString;
use orca_fs::ops::{
    DirEntry, ListDirOptions, WorkspacePathGuard, compare_dir_entries, list_dir_sync,
};
use orca_fs::ports::{Listener, scan as scan_ports};
use orca_fs::search::{
    SearchFileResult, SearchMatch, SearchOptions, SearchResult, run_text_search,
};
use orca_git::parse::status::{Area, BranchMetadata, FileStatus, StatusEntry};
use orca_git::source_control::{Action, SourceControl};
use orca_git::{GitRunner, Tier};

/// Active tab in the right sidebar top activity bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RightSidebarTab {
    #[default]
    Explorer,
    SourceControl,
    Search,
    Ports,
    Checks,
}

impl RightSidebarTab {
    pub const ALL: &'static [Self] = &[
        Self::Explorer,
        Self::SourceControl,
        Self::Search,
        Self::Ports,
        Self::Checks,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Explorer => "Files",
            Self::SourceControl => "Git",
            Self::Search => "Search",
            Self::Ports => "Ports",
            Self::Checks => "Checks",
        }
    }

    #[must_use]
    pub const fn is_git_only(self) -> bool {
        matches!(self, Self::SourceControl)
    }

    #[must_use]
    pub fn visible_for(is_folder_workspace: bool) -> &'static [Self] {
        if is_folder_workspace {
            &[Self::Explorer, Self::Search, Self::Ports, Self::Checks]
        } else {
            Self::ALL
        }
    }
}

/// Flattened file-explorer row rendered by GPUI `uniform_list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorerRow {
    pub path: PathBuf,
    pub rel_path: SharedString,
    pub name: SharedString,
    pub depth: usize,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub expanded: bool,
}

/// Virtualized file explorer backed by `orca-fs::ops` with lazy directory loading.
#[derive(Clone, Debug, Default)]
pub struct ExplorerModel {
    pub root: Option<PathBuf>,
    pub root_label: SharedString,
    pub expanded_dirs: HashSet<PathBuf>,
    pub children_cache: BTreeMap<PathBuf, Vec<DirEntry>>,
    pub flat_rows: Vec<ExplorerRow>,
    pub selected_path: Option<PathBuf>,
    pub error: Option<SharedString>,
    pub ignore_names: HashSet<String>,
}

impl ExplorerModel {
    #[must_use]
    pub fn new() -> Self {
        let mut ignore_names = HashSet::new();
        ignore_names.insert(".git".to_owned());
        ignore_names.insert("node_modules".to_owned());
        ignore_names.insert("target".to_owned());
        Self {
            ignore_names,
            ..Self::default()
        }
    }

    /// Loads a real workspace directory through `orca_fs::ops::WorkspacePathGuard`.
    pub fn load_root(&mut self, root: &Path) {
        self.root = Some(root.to_path_buf());
        self.root_label = root
            .file_name()
            .map(|n| SharedString::from(n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| SharedString::from(root.to_string_lossy().into_owned()));
        self.expanded_dirs.clear();
        self.children_cache.clear();
        self.selected_path = None;
        self.error = None;
        self.expanded_dirs.insert(root.to_path_buf());
        self.read_dir_into_cache(root);
        self.rebuild_flat_rows();
    }

    pub fn refresh(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let dirs: Vec<PathBuf> = self.expanded_dirs.iter().cloned().collect();
        self.children_cache.clear();
        self.error = None;
        self.read_dir_into_cache(&root);
        for dir in dirs {
            if dir != root && dir.starts_with(&root) {
                self.read_dir_into_cache(&dir);
            }
        }
        self.rebuild_flat_rows();
    }

    pub fn toggle_dir(&mut self, path: &Path) -> bool {
        if self.expanded_dirs.remove(path) {
            self.rebuild_flat_rows();
            return false;
        }
        self.expanded_dirs.insert(path.to_path_buf());
        if !self.children_cache.contains_key(path) {
            self.read_dir_into_cache(path);
        }
        self.rebuild_flat_rows();
        true
    }

    pub fn select(&mut self, path: PathBuf) {
        self.selected_path = Some(path);
    }

    fn read_dir_into_cache(&mut self, dir: &Path) {
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let guard = WorkspacePathGuard::new(root);
        let opts = ListDirOptions {
            follow_symlinks: false,
            ignore_names: self.ignore_names.clone(),
            offset: 0,
            max_entries: Some(2_000),
        };
        match list_dir_sync(&guard, dir, &opts) {
            Ok(mut result) => {
                result.entries.sort_by(compare_dir_entries);
                self.children_cache
                    .insert(dir.to_path_buf(), result.entries);
            }
            Err(err) => {
                self.error = Some(SharedString::from(err.to_string()));
            }
        }
    }

    pub fn rebuild_flat_rows(&mut self) {
        self.flat_rows.clear();
        let Some(root) = self.root.clone() else {
            return;
        };
        self.flatten_dir(&root, &root, 0);
    }

    fn flatten_dir(&mut self, root: &Path, dir: &Path, depth: usize) {
        let Some(entries) = self.children_cache.get(dir).cloned() else {
            return;
        };
        for entry in entries {
            let child_path = dir.join(&entry.name);
            let rel = child_path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| entry.name.clone());
            let expanded = entry.is_directory && self.expanded_dirs.contains(&child_path);
            self.flat_rows.push(ExplorerRow {
                path: child_path.clone(),
                rel_path: SharedString::from(rel),
                name: SharedString::from(entry.name),
                depth,
                is_directory: entry.is_directory,
                is_symlink: entry.is_symlink,
                expanded,
            });
            if expanded {
                self.flatten_dir(root, &child_path, depth + 1);
            }
        }
    }

    /// Synthetic tree fixture for screenshots and tests (never touches disk).
    #[must_use]
    pub fn demo() -> Self {
        let root = PathBuf::from("/demo/orca/rust-t74b-workbench");
        let mut model = Self::new();
        model.root = Some(root.clone());
        model.root_label = "rust-t74b-workbench".into();
        let src = root.join("src");
        let crates = root.join("rust/crates/orca-workbench/src");
        model.expanded_dirs.insert(root.clone());
        model.expanded_dirs.insert(crates.clone());
        model.children_cache.insert(
            root.clone(),
            vec![
                DirEntry {
                    name: "rust".into(),
                    is_directory: true,
                    is_symlink: false,
                },
                DirEntry {
                    name: "src".into(),
                    is_directory: true,
                    is_symlink: false,
                },
                DirEntry {
                    name: "Cargo.toml".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "AGENTS.md".into(),
                    is_directory: false,
                    is_symlink: false,
                },
            ],
        );
        let rust_dir = root.join("rust");
        let crates_parent = rust_dir.join("crates");
        let wb_dir = crates_parent.join("orca-workbench");
        model.expanded_dirs.insert(rust_dir.clone());
        model.expanded_dirs.insert(crates_parent.clone());
        model.expanded_dirs.insert(wb_dir.clone());
        model.children_cache.insert(
            rust_dir,
            vec![DirEntry {
                name: "crates".into(),
                is_directory: true,
                is_symlink: false,
            }],
        );
        model.children_cache.insert(
            crates_parent,
            vec![DirEntry {
                name: "orca-workbench".into(),
                is_directory: true,
                is_symlink: false,
            }],
        );
        model.children_cache.insert(
            wb_dir,
            vec![
                DirEntry {
                    name: "src".into(),
                    is_directory: true,
                    is_symlink: false,
                },
                DirEntry {
                    name: "Cargo.toml".into(),
                    is_directory: false,
                    is_symlink: false,
                },
            ],
        );
        model.children_cache.insert(
            crates.clone(),
            vec![
                DirEntry {
                    name: "lib.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "palette.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "right_sidebar.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "new_workspace.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "tab_bar.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
                DirEntry {
                    name: "workbench.rs".into(),
                    is_directory: false,
                    is_symlink: false,
                },
            ],
        );
        model.children_cache.insert(
            src,
            vec![DirEntry {
                name: "renderer".into(),
                is_directory: true,
                is_symlink: false,
            }],
        );
        model.selected_path = Some(crates.join("right_sidebar.rs"));
        model.rebuild_flat_rows();
        model
    }
}

/// Source-control panel state backed by `orca-git`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    pub kind: &'static str,
    pub submodule: bool,
}

impl Conflict {
    /// A porcelain v2 `u` record: `u XY sub m1 m2 m3 mW h1 h2 h3 path`.
    fn parse(row: &str) -> Option<Self> {
        let mut fields = row.splitn(11, ' ');
        if fields.next()? != "u" {
            return None;
        }
        let kind = match fields.next()? {
            "UU" => "Both modified",
            "AA" => "Both added",
            "DU" => "Deleted by us",
            "UD" => "Deleted by them",
            "AU" => "Added by us",
            "UA" => "Added by them",
            "DD" => "Both deleted",
            _ => return None,
        };
        let submodule = fields.next()?.starts_with('S');
        Some(Self {
            path: fields.nth(7)?.to_owned(),
            kind,
            submodule,
        })
    }

    /// Today's row choices (`getConflictResolutions`): label, and whether it stages the deletion.
    pub fn resolutions(&self) -> &'static [(&'static str, bool)] {
        match self.kind {
            _ if self.submodule => &[],
            "Both deleted" => &[("Keep deletion", true)],
            "Deleted by us" | "Deleted by them" => &[("Keep file", false), ("Keep deletion", true)],
            _ => &[("Mark as resolved", false)],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceControlModel {
    pub repo_root: Option<PathBuf>,
    pub is_folder_workspace: bool,
    pub branch: BranchMetadata,
    pub entries: Vec<StatusEntry>,
    pub conflicts: Vec<Conflict>,
    pub operation: Option<Operation>,
    pub commit_message: String,
    pub amend: bool,
    pub staged_collapsed: bool,
    pub unstaged_collapsed: bool,
    pub status_note: Option<SharedString>,
    pub error: Option<SharedString>,
    pub busy: bool,
}

impl SourceControlModel {
    pub(crate) fn set_conflicts(&mut self, rows: &[String]) {
        self.conflicts = rows.iter().filter_map(|row| Conflict::parse(row)).collect()
    }

    #[must_use]
    pub fn staged(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.area == Area::Staged)
            .collect()
    }

    #[must_use]
    pub fn unstaged(&self) -> Vec<&StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.area != Area::Staged)
            .collect()
    }

    #[must_use]
    pub fn can_commit(&self) -> bool {
        !self.is_folder_workspace
            && !self.busy
            && !self.commit_message.trim().is_empty()
            && self.entries.iter().any(|e| e.area == Area::Staged)
    }

    pub fn set_folder_workspace(&mut self, is_folder: bool) {
        self.is_folder_workspace = is_folder;
        if is_folder {
            self.repo_root = None;
            self.branch = BranchMetadata::default();
            self.entries.clear();
            self.conflicts.clear();
            self.operation = None;
            self.error = None;
            self.status_note = Some("Git is disabled for folder workspaces.".into());
        } else {
            self.status_note = None;
        }
    }

    /// Refreshes status from a real git repository on disk via `orca_git::GitRunner`.
    pub async fn refresh_async(&mut self, runner: &GitRunner, root: &Path) {
        self.is_folder_workspace = false;
        self.repo_root = Some(root.to_path_buf());
        self.error = None;
        self.busy = true;
        match runner.discover(root).await {
            Ok(Some(_)) => match runner.status(root, false, 1_000, Tier::Status).await {
                Ok(parsed) => {
                    self.set_conflicts(&parsed.unmerged_lines);
                    self.operation = match runner.discover(root).await {
                        Ok(Some(repo)) => operation::in_progress(&repo.git_dir),
                        _ => None,
                    };
                    self.branch = parsed.branch;
                    self.entries = parsed.entries;
                    self.status_note = None;
                }
                Err(err) => {
                    self.error = Some(SharedString::from(err.to_string()));
                }
            },
            Ok(None) => {
                self.set_folder_workspace(true);
            }
            Err(err) => {
                self.error = Some(SharedString::from(err.to_string()));
            }
        }
        self.busy = false;
    }

    /// Stages or unstages paths on the active repository via `orca_git::source_control`.
    pub async fn set_paths_staged_async(
        &mut self,
        runner: &GitRunner,
        paths: &[&str],
        stage: bool,
    ) -> Result<(), String> {
        if self.is_folder_workspace {
            return Err("Git actions are disabled for folder workspaces".into());
        }
        let Some(root) = self.repo_root.clone() else {
            return Err("No repository selected".into());
        };
        let sc = SourceControl::new(runner, &root);
        sc.files(paths, stage)
            .await
            .map_err(|err| err.to_string())?;
        self.refresh_async(runner, &root).await;
        Ok(())
    }

    /// Creates a commit with `self.commit_message` via `orca_git::source_control`.
    pub async fn commit_async(&mut self, runner: &GitRunner) -> Result<(), String> {
        if self.is_folder_workspace {
            return Err("Git actions are disabled for folder workspaces".into());
        }
        let message = self.commit_message.trim().to_owned();
        if message.is_empty() {
            return Err("Commit message is empty".into());
        }
        let Some(root) = self.repo_root.clone() else {
            return Err("No repository selected".into());
        };
        let sc = SourceControl::new(runner, &root);
        sc.execute(Action::Commit {
            message: &message,
            amend: self.amend,
        })
        .await
        .map_err(|err| err.to_string())?;
        self.commit_message.clear();
        self.amend = false;
        self.refresh_async(runner, &root).await;
        self.status_note = Some("Commit created.".into());
        Ok(())
    }

    /// Synthetic git status fixture for screenshots and tests.
    #[must_use]
    pub fn demo() -> Self {
        Self {
            conflicts: Vec::new(),
            operation: None,
            repo_root: Some(PathBuf::from("/demo/orca/rust-t74b-workbench")),
            is_folder_workspace: false,
            branch: BranchMetadata {
                head: Some("8822f512".into()),
                branch: Some("kdbhalala/rust-t74b-workbench".into()),
                upstream_name: Some("origin/kdbhalala/rust-t74b-workbench".into()),
                upstream_ahead_behind: Some((1, 0)),
            },
            entries: vec![
                StatusEntry {
                    path: "rust/crates/orca-workbench/src/right_sidebar.rs".into(),
                    status: FileStatus::Added,
                    area: Area::Staged,
                    old_path: None,
                    index_oid: None,
                    submodule: None,
                },
                StatusEntry {
                    path: "rust/crates/orca-workbench/src/palette.rs".into(),
                    status: FileStatus::Added,
                    area: Area::Staged,
                    old_path: None,
                    index_oid: None,
                    submodule: None,
                },
                StatusEntry {
                    path: "rust/crates/orca-workbench/src/tab_bar.rs".into(),
                    status: FileStatus::Modified,
                    area: Area::Unstaged,
                    old_path: None,
                    index_oid: None,
                    submodule: None,
                },
                StatusEntry {
                    path: "rust/crates/orca-app/src/main.rs".into(),
                    status: FileStatus::Modified,
                    area: Area::Unstaged,
                    old_path: None,
                    index_oid: None,
                    submodule: None,
                },
                StatusEntry {
                    path: "rust/crates/orca-workbench/src/new_workspace.rs".into(),
                    status: FileStatus::Untracked,
                    area: Area::Untracked,
                    old_path: None,
                    index_oid: None,
                    submodule: None,
                },
            ],
            commit_message: "feat: add right sidebar, palette, and modal".into(),
            amend: false,
            staged_collapsed: false,
            unstaged_collapsed: false,
            status_note: None,
            error: None,
            busy: false,
        }
    }
}

/// Ripgrep search panel state backed by `orca_fs::search`.
#[derive(Clone, Debug, Default)]
pub struct SearchModel {
    pub root: Option<PathBuf>,
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub files: Vec<SearchFileResult>,
    pub total_matches: usize,
    pub truncated: bool,
    pub error: Option<SharedString>,
    pub searching: bool,
}

impl SearchModel {
    pub async fn run_search_async(&mut self, root: &Path) {
        self.root = Some(root.to_path_buf());
        self.error = None;
        if self.query.trim().is_empty() {
            self.files.clear();
            self.total_matches = 0;
            self.truncated = false;
            return;
        }
        self.searching = true;
        let opts = SearchOptions {
            query: self.query.clone(),
            root_path: root.to_string_lossy().into_owned(),
            case_sensitive: Some(self.case_sensitive),
            whole_word: Some(self.whole_word),
            use_regex: Some(self.use_regex),
            max_results: Some(250),
            ..SearchOptions::default()
        };
        match run_text_search(&opts, None).await {
            Ok(SearchResult {
                files,
                total_matches,
                truncated,
            }) => {
                self.files = files;
                self.total_matches = total_matches;
                self.truncated = truncated;
            }
            Err(err) => {
                self.error = Some(SharedString::from(err.to_string()));
            }
        }
        self.searching = false;
    }

    #[must_use]
    pub fn demo() -> Self {
        Self {
            root: Some(PathBuf::from("/demo/orca/rust-t74b-workbench")),
            query: "WorkbenchShell".into(),
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            files: vec![
                SearchFileResult {
                    file_path:
                        "/demo/orca/rust-t74b-workbench/rust/crates/orca-workbench/src/workbench.rs"
                            .into(),
                    relative_path: "rust/crates/orca-workbench/src/workbench.rs".into(),
                    match_count: Some(2),
                    matches: vec![
                        SearchMatch {
                            line: 24,
                            column: 11,
                            match_length: 14,
                            line_content: "pub struct WorkbenchShell {".into(),
                            display_column: None,
                            display_match_length: None,
                        },
                        SearchMatch {
                            line: 142,
                            column: 15,
                            match_length: 14,
                            line_content: "impl Render for WorkbenchShell {".into(),
                            display_column: None,
                            display_match_length: None,
                        },
                    ],
                },
                SearchFileResult {
                    file_path: "/demo/orca/rust-t74b-workbench/rust/crates/orca-app/src/main.rs"
                        .into(),
                    relative_path: "rust/crates/orca-app/src/main.rs".into(),
                    match_count: Some(1),
                    matches: vec![SearchMatch {
                        line: 19,
                        column: 5,
                        match_length: 14,
                        line_content: "use orca_workbench::WorkbenchShell;".into(),
                        display_column: None,
                        display_match_length: None,
                    }],
                },
            ],
            total_matches: 3,
            truncated: false,
            error: None,
            searching: false,
        }
    }
}

/// Active listening port entry rendered in the Ports panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortsModel {
    pub listeners: Vec<Listener>,
    pub error: Option<SharedString>,
}

impl PortsModel {
    pub fn refresh_for_pids(&mut self, root_pids: &[u32]) {
        self.error = None;
        match scan_ports(root_pids) {
            Ok(listeners) => self.listeners = listeners,
            Err(err) => self.error = Some(SharedString::from(err.to_string())),
        }
    }

    #[must_use]
    pub fn demo() -> Self {
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        Self {
            listeners: vec![
                Listener {
                    pid: 48210,
                    address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3000),
                },
                Listener {
                    pid: 48314,
                    address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5173),
                },
                Listener {
                    pid: 48902,
                    address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
                },
            ],
            error: None,
        }
    }
}

#[must_use]
pub const fn status_badge_letter(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Modified => "M",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Copied => "C",
        FileStatus::Untracked => "U",
    }
}
