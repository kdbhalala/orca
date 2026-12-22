use std::collections::BTreeMap;

use gpui::{AppContext as _, TestAppContext};
use orca_core::ids::HostId;
use orca_core::models::workspace::{FolderWorkspace, ProjectGroup, RepoSummary};
use orca_state::WorkspaceCatalogSnapshot;
use orca_terminal_view::SplitAxis;
use orca_theme::ThemeScheme;
use orca_ui::{AppStore, WindowRegistry};
use orca_workbench::{
    AgentStatus, AppRailPartition, FixtureDataSource, HostKind, LeftSidebarView,
    OrcaStateDataSource, SidebarModel, TabDropZone, TabGroupLayout, WorkbenchTab, WorkbenchTabKind,
    WorkspaceDataSource, WorkspaceEntryKind, ZoneRect, app_rail_slot_capacity, partition_app_rail,
    resolve_drop_zone, resolve_pane_column_edge_zone,
};
use serde_json::json;

#[test]
fn orca_state_data_source_handles_git_folder_ssh_and_wsl_without_assuming_git() {
    let mut worktree_meta = BTreeMap::new();
    worktree_meta.insert(
        "repo-local::/Users/dev/orca/wt-1".to_owned(),
        json!({
            "displayName": "wt-1",
            "branch": "feat/workbench",
            "isUnread": true,
            "isPinned": true
        }),
    );
    worktree_meta.insert(
        "repo-ssh::/srv/app".to_owned(),
        json!({
            "displayName": "prod-app",
            "hostId": "ssh:prod-eu",
            "branch": "main"
        }),
    );
    let catalog = WorkspaceCatalogSnapshot {
        revision: 3,
        repos: vec![
            RepoSummary {
                id: "repo-local".to_owned(),
                display_name: Some("orca".to_owned()),
                connection_id: None,
                worktree_base_ref: None,
                extra: BTreeMap::new(),
            },
            RepoSummary {
                id: "repo-ssh".to_owned(),
                display_name: Some("cloud".to_owned()),
                connection_id: Some(Some("prod-eu".to_owned())),
                worktree_base_ref: None,
                extra: BTreeMap::new(),
            },
        ],
        projects: Vec::new(),
        project_groups: vec![ProjectGroup {
            id: "grp-notes".to_owned(),
            name: "Notes".to_owned(),
            parent_path: None,
            parent_group_id: None,
            created_from: "user".to_owned(),
            is_collapsed: true,
            extra: BTreeMap::new(),
        }],
        folder_workspaces: vec![
            FolderWorkspace {
                id: "fld-1".to_owned(),
                project_group_id: "grp-notes".to_owned(),
                project_id: None,
                name: "design-docs".to_owned(),
                folder_path: "/Users/dev/notes".to_owned(),
                connection_id: None,
                execution_host_id: None,
                is_archived: false,
                is_unread: false,
                is_pinned: false,
                extra: BTreeMap::new(),
            },
            FolderWorkspace {
                id: "fld-wsl".to_owned(),
                project_group_id: "grp-notes".to_owned(),
                project_id: None,
                name: "linux-scratch".to_owned(),
                folder_path: "/home/dev/scratch".to_owned(),
                connection_id: None,
                execution_host_id: Some(Some(HostId::to_runtime("wsl:Ubuntu-24.04"))),
                is_archived: false,
                is_unread: true,
                is_pinned: false,
                extra: BTreeMap::new(),
            },
        ],
        worktree_meta,
        ssh_targets: Vec::new(),
    };

    let snapshot = OrcaStateDataSource::from_catalog(&catalog).load_snapshot();
    let folder = snapshot
        .workspaces
        .iter()
        .find(|w| w.id.as_ref() == "fld-1")
        .expect("folder workspace present");
    assert_eq!(folder.kind, WorkspaceEntryKind::Folder);
    assert_eq!(folder.branch, None);
    assert_eq!(folder.git_summary, None);

    let wsl_folder = snapshot
        .workspaces
        .iter()
        .find(|w| w.id.as_ref() == "fld-wsl")
        .expect("wsl folder workspace present");
    assert_eq!(wsl_folder.host_kind, HostKind::Wsl);
    assert_eq!(wsl_folder.branch, None);

    let ssh_wt = snapshot
        .workspaces
        .iter()
        .find(|w| w.name.as_ref() == "prod-app")
        .expect("ssh worktree present");
    assert_eq!(ssh_wt.host_kind, HostKind::Ssh);
    assert_eq!(ssh_wt.kind, WorkspaceEntryKind::RemoteWorkspace);

    let notes_group = snapshot
        .projects
        .iter()
        .find(|p| p.id.as_ref() == "grp-notes" && p.host_id.as_ref() == "local")
        .expect("local notes group present");
    assert!(notes_group.collapsed);
}

#[test]
fn app_rail_overflow_partition_matches_electron_contract() {
    assert_eq!(app_rail_slot_capacity(0.0), 0);
    assert_eq!(app_rail_slot_capacity(42.0 * 9.0), 9);
    // 6 destinations + Workspaces + Customize + Account = 9 fits with no More.
    assert_eq!(
        partition_app_rail(6, 9),
        AppRailPartition {
            shown_destinations: 6,
            more: false
        }
    );
    // Tighter height folds bottom destinations into More.
    assert_eq!(
        partition_app_rail(6, 6),
        AppRailPartition {
            shown_destinations: 3,
            more: true
        }
    );
    // Floor preserves Workspaces, More, Account.
    assert_eq!(
        partition_app_rail(6, 2),
        AppRailPartition {
            shown_destinations: 0,
            more: true
        }
    );
}

#[test]
fn tab_group_reorder_close_successor_and_drop_zones() {
    let mut layout = TabGroupLayout::single(vec![
        WorkbenchTab {
            id: 1,
            workspace_id: "ws-1".into(),
            title: "pinned".into(),
            kind: WorkbenchTabKind::Terminal,
            dirty: false,
            pinned: true,
            has_activity: false,
        },
        WorkbenchTab {
            id: 2,
            workspace_id: "ws-1".into(),
            title: "a".into(),
            kind: WorkbenchTabKind::Terminal,
            dirty: false,
            pinned: false,
            has_activity: false,
        },
        WorkbenchTab {
            id: 3,
            workspace_id: "ws-1".into(),
            title: "b".into(),
            kind: WorkbenchTabKind::Editor,
            dirty: true,
            pinned: false,
            has_activity: false,
        },
    ]);

    // Unpinned tab cannot reorder ahead of pinned tab.
    assert!(layout.reorder_tab(1, 3, 0));
    let ids: Vec<u64> = layout.groups[&1].tabs.iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![1, 3, 2]);

    // Dropping onto right edge creates a horizontal split group.
    assert!(layout.drop_tab(1, 2, 1, TabDropZone::Right));
    assert!(layout.has_split_groups());
    assert_eq!(layout.group_ids().len(), 2);

    // Closing the only tab in the new group collapses the split back to 1 group.
    assert!(layout.close_tab(2, 2));
    assert!(!layout.has_split_groups());
    assert_eq!(layout.group_ids(), vec![1]);

    // Closing active pinned tab selects its immediate successor (tab 3).
    assert!(layout.close_tab(1, 1));
    assert_eq!(layout.groups[&1].active_tab_id, Some(3));

    // Drop-zone geometry checks.
    let rect = ZoneRect {
        left: 0.0,
        top: 0.0,
        width: 300.0,
        height: 200.0,
    };
    assert_eq!(resolve_drop_zone(rect, 150.0, 100.0), TabDropZone::Center);
    assert_eq!(resolve_drop_zone(rect, 10.0, 100.0), TabDropZone::Left);
    assert_eq!(resolve_drop_zone(rect, 290.0, 100.0), TabDropZone::Right);
    assert_eq!(resolve_drop_zone(rect, 150.0, 5.0), TabDropZone::Up);
    assert_eq!(resolve_drop_zone(rect, 150.0, 195.0), TabDropZone::Down);
    assert_eq!(
        TabDropZone::Left.split_axis(),
        Some((SplitAxis::Horizontal, true))
    );

    let body = ZoneRect {
        left: 0.0,
        top: 32.0,
        width: 300.0,
        height: 168.0,
    };
    // Source tab strip pull-out band ignores drags too close to the strip top.
    assert_eq!(
        resolve_pane_column_edge_zone(rect, body, 150.0, 40.0, true),
        None
    );
    assert_eq!(
        resolve_pane_column_edge_zone(rect, body, 10.0, 100.0, true),
        Some(TabDropZone::Left)
    );
}

#[test]
fn agent_status_tick_notifies_only_target_row_entity() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });

    let source = FixtureDataSource::benchmark(50, 2);
    let model = cx.update(|cx| cx.new(|cx| SidebarModel::from_source(&source, cx)));
    let model_clone = model.clone();
    let window = cx.add_window(|_, cx| LeftSidebarView::new(model_clone, None, cx));

    let (sidebar_stats, target_stats, other_stats) = cx
        .read_window(&window, |view, cx| {
            let v = view.read(cx);
            (
                v.stats(),
                v.row_view("ws-0000").expect("target").read(cx).stats(),
                v.row_view("ws-0010").expect("other").read(cx).stats(),
            )
        })
        .expect("read stats");

    sidebar_stats.reset();
    target_stats.reset();
    other_stats.reset();

    cx.update(|cx| {
        model.update(cx, |m, cx| {
            m.set_agent_status("ws-0000", AgentStatus::Working { spinner_frame: 3 }, cx);
        });
    });

    assert_eq!(target_stats.notify_count(), 1);
    assert_eq!(other_stats.notify_count(), 0);
    assert_eq!(sidebar_stats.notify_count(), 0);
}

#[test]
fn jump_selects_typed_workspace() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });
    let window = cx.add_window(|w, cx| {
        let shell = orca_workbench::WorkbenchShell::new(
            &FixtureDataSource::demo(),
            TabGroupLayout::demo(),
            Default::default(),
            cx,
        );
        shell.keyboard.focus(w, cx);
        shell
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(
        window.into(),
        if cfg!(target_os = "macos") {
            "cmd-j s c r a t c h enter"
        } else {
            "ctrl-shift-j s c r a t c h enter"
        },
    );
    cx.read_window(&window, |view, cx| {
        assert_eq!(
            view.read(cx)
                .sidebar_model
                .read(cx)
                .active_workspace_record(cx)
                .unwrap()
                .name
                .as_ref(),
            "scratchpad"
        )
    })
    .unwrap();
}

#[test]
fn palette_matches_paths_branches_projects_and_unicode() {
    use orca_workbench::palette::rank;
    let mut items = FixtureDataSource::demo().load_snapshot().workspaces;
    items.truncate(2);
    items[0].name = "𠮷-田.txt".into();
    items[0].branch = Some("demo/notification-revamp".into());
    items[0].project_id = "acme/orca".into();
    let full = "/work/centralized-notification/src/app.ts";
    items[0].path = Some(full.into());
    items[1].name = "centralized".into();
    assert_eq!(rank("centralized", &items), [1, 0]);
    for q in [
        full,
        "src/app.ts",
        "notification-revamp",
        "acme/orca",
        "𠮷田",
    ] {
        assert_eq!(rank(q, &items), [0]);
    }
    assert!(rank("𠮷𠮷", &items).is_empty());
}

#[test]
fn terminal_visibility_derives_from_active_tab_across_close_and_switch() {
    use orca_terminal_view::{
        DEFAULT_SCROLLBACK, SplitTerminalView, TerminalSession, TerminalView,
    };
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });
    let dir_a = tempfile::tempdir().expect("dir_a");
    let dir_b = tempfile::tempdir().expect("dir_b");
    let ws_a = orca_workbench::WorkspaceRecord {
        id: "local::a".into(),
        host_id: "local".into(),
        host_kind: HostKind::Local,
        project_id: "p".into(),
        name: "a".into(),
        path: Some(dir_a.path().display().to_string().into()),
        kind: WorkspaceEntryKind::Folder,
        branch: None,
        git_summary: None,
        unread_count: 0,
        pinned: false,
        archived: false,
        agent_status: AgentStatus::Idle,
    };
    let ws_b = orca_workbench::WorkspaceRecord {
        id: "local::b".into(),
        path: Some(dir_b.path().display().to_string().into()),
        name: "b".into(),
        ..ws_a.clone()
    };

    let (tabs, right, t1, t2) = cx.update(|cx| {
        let tabs = cx.new(|_| {
            orca_workbench::TabGroupTreeView::new(TabGroupLayout::single(vec![WorkbenchTab {
                id: 1,
                workspace_id: ws_a.id.clone(),
                title: "T1".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: false,
                has_activity: false,
            }]))
        });
        let right = cx.new(|_| orca_workbench::right_sidebar::RightSidebarView::new(true));
        let t1 = cx
            .new(|cx| TerminalView::new(TerminalSession::headless(80, 24, DEFAULT_SCROLLBACK), cx));
        let t2 = cx
            .new(|cx| TerminalView::new(TerminalSession::headless(80, 24, DEFAULT_SCROLLBACK), cx));
        let s1 = cx.new(|cx| SplitTerminalView::new(t1.clone(), cx));
        let s2 = cx.new(|cx| SplitTerminalView::new(t2.clone(), cx));
        tabs.update(cx, |t, cx| {
            t.attach_terminal_view_for_tab(1, s1);
            let id2 = t
                .layout
                .add_tab(1, ws_a.id.clone(), "T2".into(), WorkbenchTabKind::Terminal);
            assert_eq!(id2, 2);
            t.attach_terminal_view_for_tab(id2, s2);
            t.sync_terminal_visibility(cx);
        });
        (tabs, right, t1, t2)
    });

    // Initially tab 2 is active so only t2 is visible.
    cx.update(|cx| {
        assert!(!t1.read(cx).is_visible());
        assert!(t2.read(cx).is_visible());
    });

    // Closing active tab 2 must unfreeze neighbour t1 immediately.
    cx.update(|cx| {
        tabs.update(cx, |t, cx| t.force_close_tab(1, 2, cx));
        assert!(t1.read(cx).is_visible());
        assert!(!t2.read(cx).is_visible());
    });

    // Switching workspaces hides ws_a's terminal and shows only active tab on restore.
    let window = cx.add_window(|_, cx| {
        orca_workbench::WorkbenchShell::new(
            &FixtureDataSource::demo(),
            TabGroupLayout::single(Vec::new()),
            Default::default(),
            cx,
        )
    });
    let _ = window.update(&mut cx, |_, window, cx| {
        tabs.update(cx, |t, cx| {
            t.switch_workspace(Some(&ws_a), &right, window, cx);
            let t_a1 = t.active_terminal_view(cx).expect("ws_a initial term");
            let t_a2 = cx.new(|cx| {
                TerminalView::new(TerminalSession::headless(80, 24, DEFAULT_SCROLLBACK), cx)
            });
            let s_a2 = cx.new(|cx| SplitTerminalView::new(t_a2.clone(), cx));
            let id_new =
                t.layout
                    .add_tab(1, ws_a.id.clone(), "T3".into(), WorkbenchTabKind::Terminal);
            t.attach_terminal_view_for_tab(id_new, s_a2);
            t.sync_terminal_visibility(cx);
            assert!(t_a2.read(cx).is_visible());
            assert!(!t_a1.read(cx).is_visible());

            // Switch to ws_b: both ws_a tabs must be hidden.
            t.switch_workspace(Some(&ws_b), &right, window, cx);
            assert!(!t_a1.read(cx).is_visible());
            assert!(!t_a2.read(cx).is_visible());

            // Switch back to ws_a: ONLY active tab t_a2 is visible (not every tab!).
            t.switch_workspace(Some(&ws_a), &right, window, cx);
            assert!(!t_a1.read(cx).is_visible());
            assert!(t_a2.read(cx).is_visible());

            // Closing active tab t_a2 unfreezes t_a1.
            t.force_close_tab(1, id_new, cx);
            assert!(t_a1.read(cx).is_visible());
            t.terminate_all_terminals(cx);
        });
    });
}
