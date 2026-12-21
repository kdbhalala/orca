//! Ripgrep text search and quick-open file listing integration (T27).

pub mod binary;
pub mod diagnostics;
pub mod globs;
pub mod parser;
pub mod runner;
pub mod types;

pub use binary::{
    BUNDLED_RIPGREP_PACKAGE_BIN_DIR, BUNDLED_RIPGREP_PLATFORMS, BUNDLED_RIPGREP_RESOURCE_DIR,
    BundledRipgrepEnv, PATH_RIPGREP_COMMAND, bundled_ripgrep_binary_name, bundled_ripgrep_command,
    bundled_ripgrep_wsl_shell_command, resolve_bundled_ripgrep_path, to_bundled_ripgrep_platform,
};
pub use diagnostics::{
    POSIX_UNOPENABLE_PATH_OS_ERRORS, RipgrepSearchDiagnostics, WINDOWS_UNOPENABLE_PATH_OS_ERRORS,
    per_path_os_error,
};
pub use globs::{
    HIDDEN_DIR_BLOCKLIST, QuickOpenRgArgs, RgOutputMode, build_exclude_path_prefixes,
    build_hidden_dir_exclude_globs, build_rg_args, build_rg_args_for_quick_open,
    is_crlf_incompatible_regex, normalize_quick_open_rg_line, ripgrep_pattern_mode_args,
    should_exclude_quick_open_rel_path, should_include_quick_open_path, split_search_glob_patterns,
    to_rg_exclude_globs, to_rg_include_globs,
};
pub use parser::{
    IngestVerdict, RipgrepFilenameDecoder, SearchAccumulator, finalize, ingest_rg_json_line,
    limit_search_result_to_content_budget,
};
pub use runner::{
    list_quick_open_files, list_quick_open_files_with_rg, run_text_search, run_text_search_with_rg,
};
pub use types::{
    CancelToken, DEFAULT_SEARCH_MAX_RESULTS, FILE_INVENTORY_MAX_BYTES,
    FILE_INVENTORY_MAX_PATH_BYTES, MAX_LINE_CONTENT_LENGTH, QUICK_OPEN_LISTING_MAX_RESULTS,
    QUICK_OPEN_TIMEOUT_MS, QuickOpenFilePathSearchResult, QuickOpenListOptions,
    SEARCH_MAX_FILE_SIZE_MB, SEARCH_SUBPROCESS_MAX_LINE_BYTES, SEARCH_TIMEOUT_MS, SearchError,
    SearchFileResult, SearchLane, SearchMatch, SearchOptions, SearchResult,
};

/// Reuse the listing and matcher scratch space across quick-open keystrokes.
pub struct QuickOpenIndex {
    paths: Vec<String>,
    matcher: nucleo_matcher::Matcher,
}

impl QuickOpenIndex {
    pub fn new(paths: Vec<String>) -> Self {
        Self {
            paths,
            matcher: nucleo_matcher::Matcher::new(nucleo_matcher::Config::DEFAULT.match_paths()),
        }
    }

    pub fn search(&mut self, query: &str, limit: usize) -> Vec<&str> {
        use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        pattern
            .match_list(self.paths.iter().map(String::as_str), &mut self.matcher)
            .into_iter()
            .take(limit)
            .map(|(path, _)| path)
            .collect()
    }
}
