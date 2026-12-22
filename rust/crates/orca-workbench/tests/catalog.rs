use gpui::AppContext as _;
use orca_workbench::{
    FixtureDataSource, OrcaStateDataSource, TabGroupLayout, WorkbenchShell, WorkspaceDataSource,
    catalog, right_sidebar::ScAction,
};
use std::{fs, process::Command};

#[test]
fn workspace_catalog_survives_restart_without_clobbering_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("state");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.email=test@example.org",
        "-c",
        "user.name=Test",
        "commit",
        "--allow-empty",
        "-m",
        "initial",
    ]);
    let path = repo.to_str().unwrap();
    let folder = tmp.path().join("existing");
    fs::create_dir(&folder).unwrap();
    let mut cx = gpui::TestAppContext::single();
    cx.update(|cx| {
        orca_ui::AppStore::init(cx, orca_theme::ThemeScheme::Dark);
        orca_ui::WindowRegistry::init(cx, None);
    });
    let window = cx.add_window(|w, cx| {
        let mut shell = WorkbenchShell::new(
            &FixtureDataSource::demo(),
            TabGroupLayout::demo(),
            Default::default(),
            cx,
        );
        shell.catalog_path = Ok(root.clone());
        shell.keyboard.focus(w, cx);
        shell.open_dialog(true, cx);
        shell.dialog.as_mut().unwrap().query = folder.to_str().unwrap().into();
        shell
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    let panel = cx
        .read_window(&window, |view, cx| {
            let shell = view.read(cx);
            assert!(shell.dialog.is_none());
            shell.right.clone()
        })
        .unwrap();
    assert!(catalog::create(&root, path, Some(("HEAD", "existing"))).is_err());
    let wt = catalog::create(&root, path, Some(("HEAD", "feature"))).unwrap();
    let checkout = tmp.path().join("feature");
    assert!(checkout.join(".git").exists());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let store = orca_state::ProfileStateStore::open_profile(&root, "default")
                .await
                .unwrap();
            let saved = store.read_workspace_catalog().await.unwrap();
            let snapshot = OrcaStateDataSource::from_catalog(&saved).load_snapshot();
            assert_eq!(snapshot.workspaces.len(), 2);
            assert!(snapshot.workspaces.contains(&wt));
        });
    fs::write(checkout.join("sample.txt"), "needle").unwrap();
    panel.update(&mut cx, |p, cx| {
        p.set_root_path(checkout, false, cx);
        p.run(ScAction::Refresh, cx)
    });
    cx.run_until_parked();
    panel.update(&mut cx, |p, cx| {
        p.run(ScAction::StageFile("sample.txt".into()), cx);
        p.search.query = "needle".into();
        p.run(ScAction::Search, cx)
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let p = panel.read(cx);
        assert_eq!(
            p.source_control.staged().len(),
            1,
            "{:?}",
            p.source_control.error
        );
        assert_eq!(p.search.total_matches, 1, "{:?}", p.search.error);
    });
}
