use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.org",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
}

#[test]
fn text_changed_after_approval_does_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let (data, repo) = (temp.path().join("data"), temp.path().join("repo"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("orca.yaml"), "scripts:\n  setup: echo approved\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "one"]);
    let input = repo.to_str().unwrap();
    let plan = plan(&data, input).unwrap().unwrap();
    assert_eq!(plan.decision, Decision::Ask { changed: false });
    let approval = runtime()
        .unwrap()
        .block_on(project::approve(
            &data,
            &plan.project,
            Kind::Setup,
            &plan.content,
            false,
        ))
        .unwrap();
    let ws = crate::catalog::create(&data, input, Some(("main", "one"))).unwrap();
    let dir = PathBuf::from(ws.path.as_deref().unwrap());
    let Created::Ready(launch) = inspect(&plan, &ws, true, &approval).unwrap() else {
        panic!("approved text must run");
    };
    assert!(launch.setup.is_some());

    std::fs::write(dir.join("orca.yaml"), "scripts:\n  setup: echo changed\n").unwrap();
    let Created::Changed {
        content, fallback, ..
    } = inspect(&plan, &ws, true, &approval).unwrap()
    else {
        panic!("changed text ran");
    };
    assert_eq!(content, "echo changed");
    assert!(fallback.setup.is_none());

    // The same approval is found again, and only for the same text.
    let again = super::plan(&data, input).unwrap().unwrap();
    assert_eq!(again.decision, Decision::Run);
    std::fs::write(repo.join("orca.yaml"), "scripts:\n  setup: echo two\n").unwrap();
    git(&repo, &["commit", "-qam", "two"]);
    let changed = super::plan(&data, input).unwrap().unwrap();
    assert_eq!(changed.decision, Decision::Ask { changed: true });

    // A checkout without the file still cannot let the branch's new text run unasked.
    std::fs::remove_file(repo.join("orca.yaml")).unwrap();
    let blind = super::plan(&data, input).unwrap().unwrap();
    let ws = crate::catalog::create(&data, input, Some(("main", "two"))).unwrap();
    assert!(matches!(
        inspect(&blind, &ws, true, &blind.approval).unwrap(),
        Created::Changed { .. }
    ));

    // "Ask every time": trusting always still runs only the text that was shown.
    std::fs::write(repo.join("orca.yaml"), "scripts:\n  setup: echo shown\n").unwrap();
    let mut settings = blind.project.settings.clone();
    settings.run = Some("ask".into());
    project::save(&data, &blind.project, &settings).unwrap();
    let asked = super::plan(&data, input).unwrap().unwrap();
    let stored = asked.consent(Approval::Always, &asked.content);
    let ws = crate::catalog::create(&data, input, Some(("main", "three"))).unwrap();
    assert!(matches!(
        inspect(&asked, &ws, true, &stored).unwrap(),
        Created::Changed { .. }
    ));
}
