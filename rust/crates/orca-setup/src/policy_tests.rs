use serde_json::json;

use super::*;
use crate::yaml;

const YAML: &str = "scripts:\n  setup: |\n    pnpm worktree:setup\n  archive: echo bye\ndefaultTabs:\n  - title: Shell\n  - title: Dev server\n    command: pnpm dev\n";

fn settings(source: Option<&str>, setup: &str) -> Settings {
    Settings {
        source: source.map(Into::into),
        setup: setup.into(),
        ..Settings::default()
    }
}

#[test]
fn source_policy_matches_typescript() {
    // `hook-command-source-policy.ts`
    for (stored, local, want) in [
        (None, false, Source::Shared),
        (None, true, Source::Local),
        (Some("shared-only"), true, Source::Shared),
        (Some("local-only"), false, Source::Local),
        (Some("run-both"), false, Source::Both),
        (Some("garbage"), true, Source::Shared),
    ] {
        assert_eq!(Source::resolve(stored, local), want, "{stored:?} {local}");
    }
}

#[test]
fn trust_content_and_hash_match_typescript() {
    let hooks = yaml::parse(YAML).unwrap();
    let content = setup_trust_content(&Settings::default(), Some(&hooks));
    assert_eq!(
        content,
        "pnpm worktree:setup\n\n# defaultTabs[2] Dev server\npnpm dev"
    );
    // From `hashOrcaHookScript` (node, `createHash('sha256').update(content.trim())`).
    assert_eq!(
        trust::hash(&content),
        include_str!("../fixtures/setup.sha256").trim()
    );
    assert_eq!(
        setup_trust_content(&settings(Some("local-only"), ""), Some(&hooks)),
        ""
    );
}

#[test]
fn run_both_runs_shared_then_local_and_approves_only_shared() {
    let hooks = yaml::parse("scripts:\n  setup: shared\n").unwrap();
    let script = setup(&settings(Some("run-both"), "mine"), Some(&hooks));
    assert_eq!(script.command().as_deref(), Some("shared\nmine"));
    assert_eq!(script.shared, "shared");
    // A local script with no chosen policy replaces the repo's.
    let script = setup(&settings(None, "mine"), Some(&hooks));
    assert_eq!(script.command().as_deref(), Some("mine"));
}

#[test]
fn approval_table() {
    let mut store = json!({});
    trust::confirm(&mut store, "r", Kind::Setup, &trust::hash("one"), 1);
    let ask = |changed| Decision::Ask { changed };
    let stored = |s: &serde_json::Value| Approval::stored(s, "r", Kind::Setup, false);
    for (run, content, want) in [
        (RunPolicy::Run, "one", Decision::Run),
        (RunPolicy::Run, " one\n", Decision::Run),
        (RunPolicy::Run, "two", ask(true)),
        (RunPolicy::Ask, "one", ask(false)),
        (RunPolicy::Skip, "one", Decision::Skip),
    ] {
        assert_eq!(
            setup_decision(true, run, content, &stored(&store)),
            want,
            "{run:?} {content}"
        );
    }
    // An approved setup never covers the archive script.
    let archive = Script {
        shared: "one".into(),
        local: String::new(),
    };
    let approval = Approval::stored(&store, "r", Kind::Archive, false);
    assert_eq!(archive_decision(&archive, &approval), ask(false));
    // Always trust covers anything, unless the repo id is on several hosts.
    trust::trust_always(&mut store, "r", 2);
    assert_eq!(
        setup_decision(true, RunPolicy::Run, "two", &stored(&store)),
        Decision::Run
    );
    assert!(!Approval::stored(&store, "r", Kind::Setup, true).covers("two"));
}

#[test]
fn stored_shape_and_corrupt_state() {
    let mut store = json!({"r": {"setup": {"contentHash": "a", "approvedAt": 1}}});
    trust::confirm(&mut store, "r", Kind::Setup, "b", 2);
    assert_eq!(
        store,
        json!({"r": {"setup": {"contentHash": "b", "approvedAt": 2, "previousContentHashes": ["a"]}}})
    );
    for corrupt in [
        json!(null),
        json!([1]),
        json!({"r": "yes"}),
        json!({"r": {"all": true, "setup": {"contentHash": 5}}}),
    ] {
        let approval = Approval::stored(&corrupt, "r", Kind::Setup, false);
        assert!(!approval.covers("x"), "{corrupt}");
    }
    trust::clear(&mut store, "r");
    assert_eq!(store, json!({}));
}
