//! Set ORCA_COW_HELPER to the compiled native/worktree-cow-clone helper.
use orca_git::{
    GitCommand, GitRunner, Tier,
    worktrees::{CopyMode, Template, Worktrees},
};
use std::{fs, path::PathBuf, time::Instant};

#[tokio::main]
async fn main() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path();
    let repo = parent.join("repo");
    fs::create_dir(&repo).unwrap();
    let runner = GitRunner::default();
    let run = |args: Vec<&str>| runner.run(GitCommand::new(&repo, args).write());
    run(vec!["init", "-q"]).await.unwrap().into_ok().unwrap();
    run(vec!["symbolic-ref", "HEAD", "refs/heads/main"])
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    fs::write(repo.join(".gitignore"), "cache/\n").unwrap();
    for d in 0..100 {
        let dir = repo.join(format!("dir{d}"));
        fs::create_dir(&dir).unwrap();
        for f in 0..100 {
            fs::write(dir.join(f.to_string()), "tracked").unwrap();
        }
    }
    run(vec!["add", "."]).await.unwrap().into_ok().unwrap();
    run(vec![
        "-c",
        "user.name=test",
        "-c",
        "user.email=a@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "fixture",
    ])
    .await
    .unwrap()
    .into_ok()
    .unwrap();
    let tier = Tier::Status;
    macro_rules! compare {
        ($label:expr,$fast:expr,$cli:expr) => {
            let mut fast = vec![];
            let mut cli = vec![];
            for _ in 0..11 {
                let t = Instant::now();
                let a = $fast;
                fast.push(t.elapsed());
                let t = Instant::now();
                let b = $cli;
                cli.push(t.elapsed());
                assert_eq!(a, b);
            }
            fast.sort();
            cli.sort();
            println!("{} gix {:?}, CLI {:?}", $label, fast[5], cli[5]);
        };
    }
    compare!(
        "HEAD",
        runner.head_oid(&repo, tier).await.unwrap(),
        run(vec!["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout_lossy()
            .trim()
            .to_owned()
    );
    compare!(
        "log",
        runner.log(&repo, 10, None, tier).await.unwrap(),
        runner.log_cli(&repo, 10, None, tier).await.unwrap()
    );
    let oid = runner.head_oid(&repo, tier).await.unwrap();
    let refs = (1..5000)
        .map(|i| format!("create refs/heads/b{i} {oid}\n"))
        .collect::<String>();
    runner
        .run(
            GitCommand::new(&repo, ["update-ref", "--stdin"])
                .stdin(refs.into_bytes())
                .write(),
        )
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    run(vec!["pack-refs", "--all"])
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    compare!(
        "5000 branches",
        runner.branch_refs(&repo, tier).await.unwrap(),
        runner.branch_refs_cli(&repo, tier).await.unwrap()
    );
    let helper = PathBuf::from(std::env::var_os("ORCA_COW_HELPER").expect("set ORCA_COW_HELPER"));
    let manager = Worktrees::open(&runner, Some(&repo))
        .await
        .unwrap()
        .unwrap();
    let template = manager
        .create(parent, "template", None, "main")
        .await
        .unwrap();
    runner
        .run(GitCommand::new(&repo, ["worktree", "lock", template.to_str().unwrap()]).write())
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    for i in 0..6 {
        let cow = i % 2 == 0;
        let t = Instant::now();
        let (path, mode) = manager
            .create_with_template(
                parent,
                &format!("feature/{i}"),
                None,
                "main",
                cow.then_some(Template {
                    path: &template,
                    helper: &helper,
                }),
            )
            .await
            .unwrap();
        println!("{mode:?} total {:?}", t.elapsed());
        assert_eq!(
            mode,
            if cow {
                CopyMode::Cloned
            } else {
                CopyMode::Copied
            }
        );
        assert_eq!(fs::read(path.join("dir99/99")).unwrap(), b"tracked");
        manager.remove(&path).await.unwrap();
    }
}
