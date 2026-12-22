use super::*;
use orca_editor::Choice;
use std::{fs, path::Path};

fn memory(label: &str) -> anyhow::Result<()> {
    let rss = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    println!(
        "image {label} {} {}",
        String::from_utf8_lossy(&rss.stdout).trim(),
        super::super::diff::footprint_mib()?
    );
    Ok(())
}

async fn shots(gate: &Gate, label: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    for (dark, theme) in [(true, "dark"), (false, "light")] {
        gate.window
            .update(cx, |s, w, cx| s.set_theme(dark, w, cx))?;
        gate.frame(cx)?;
        gate.shot(&format!("{label}-{theme}"), cx)?;
    }
    Ok(())
}
/// Measurement only: opens a 5,000-line file with 100 conflicts and prints the time to the first frame.
async fn big(gate: &Gate, wt: &Path, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let git = |args: &[&str]| git_output(wt, args);
    let contents = |label: &str| {
        (0..100)
            .map(|block| {
                let shared = (0..49)
                    .map(|n| format!("shared {block} {n}\n"))
                    .collect::<String>();
                format!("{label} {block}\n{shared}")
            })
            .collect::<String>()
    };
    for label in ["base", "incoming", "current"] {
        if label == "incoming" {
            git(&["checkout", "-qb", "incoming"])?;
        }
        if label == "current" {
            git(&["checkout", "-q", "-b", "current", "HEAD~1"])?;
        }
        fs::write(wt.join("big.txt"), contents(label))?;
        git(&["add", "big.txt"])?;
        git(&["commit", "-qm", label])?;
    }
    anyhow::ensure!(git(&["merge", "incoming"]).is_err());
    gate.click("rsb-tab-Git", cx).await?;
    gate.wait_for("conflict row", |_| true, WAIT_TIMEOUT, cx)
        .await?;
    gate.pause(Duration::from_millis(500), cx).await;
    let started = std::time::Instant::now();
    gate.click("conflict-big.txt", cx).await?;
    gate.wait_for(
        "conflict blocks",
        |cx| {
            gate.window
                .update(cx, |s, _, cx| s.tab_groups.read(cx).active_editor())
                .ok()
                .flatten()
                .is_some_and(|e| {
                    e.read_with(cx, |e, _| e.text().is_some_and(|t| t.contains("<<<<<<<")))
                })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.frame(cx)?;
    println!(
        "conflict_open {:.1}",
        started.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}
pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "golden-conflict", cx)
        .await?;
    let wt = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join("golden-conflict");
    if std::env::var_os("GATE_BIG_CONFLICT").is_some() {
        return big(gate, &wt, cx).await;
    }
    let git = |args: &[&str]| git_output(&wt, args);
    let file = wt.join("rules.txt");
    let gap = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
    let contents = |label: &str| format!("first {label}\n{gap}last {label}\n");
    let png = wt.join("cover.png");
    for label in ["base", "incoming", "current"] {
        if label == "incoming" {
            git(&["checkout", "-qb", "incoming"])?;
        }
        if label == "current" {
            git(&["checkout", "-q", "-b", "current", "HEAD~1"])?;
        }
        fs::write(&file, contents(label))?;
        if label == "current" {
            fs::remove_file(wt.join("notes.txt"))?
        } else {
            fs::write(wt.join("notes.txt"), contents(label))?
        }
        if label == "base" {
            image::RgbImage::from_pixel(4000, 3000, image::Rgb([41, 96, 145])).save(&png)?;
        }
        git(&["add", "."])?;
        git(&["commit", "-qm", label])?;
    }
    anyhow::ensure!(git(&["merge", "incoming"]).is_err());
    image::RgbImage::from_pixel(4000, 3000, image::Rgb([79, 148, 120])).save(&png)?;
    image::RgbImage::from_pixel(640, 480, image::Rgb([169, 102, 84])).save(wt.join("added.png"))?;
    gate.click("rsb-tab-Git", cx).await?;
    gate.click("all-diff", cx).await?;
    gate.pause(Duration::from_millis(250), cx).await;
    shots(gate, "skipped", cx).await?;
    gate.click("conflict-notes.txt", cx).await?;
    gate.pause(Duration::from_millis(250), cx).await;
    shots(gate, "delete-modify", cx).await?;
    gate.click("conflict-rules.txt", cx).await?;
    let editor = |cx: &mut AsyncApp| {
        gate.window
            .update(cx, |s, _, cx| s.tab_groups.read(cx).active_editor())
            .ok()
            .flatten()
    };
    gate.wait_for(
        "conflict blocks",
        |cx| {
            editor(cx).is_some_and(|e| {
                e.read_with(cx, |e, _| e.text().is_some_and(|t| t.contains("<<<<<<<")))
            })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    shots(gate, "conflicts", cx).await?;
    let e = editor(cx).ok_or_else(|| anyhow::anyhow!("no editor"))?;
    gate.click("tab-body-1", cx).await?;
    e.update(cx, |e, cx| e.choose(Choice::Current, cx));
    e.update(cx, |e, cx| e.choose(Choice::Both, cx));
    gate.press_spec("cmd-z", cx)?;
    anyhow::ensure!(e.read_with(cx, |e, _| e.text().is_some_and(|t| t.contains("<<<<<<<"))));
    gate.press_spec("cmd-shift-z", cx)?;
    gate.press_spec("cmd-s", cx)?;
    let expected = format!("first current\n{gap}last current\nlast incoming\n");
    gate.wait_for(
        "saved bytes",
        |_| fs::read(&file).is_ok_and(|b| b == expected.as_bytes()),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("resolve-rules.txt", cx).await?;
    gate.wait_for(
        "resolved index",
        |_| {
            git(&[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--",
                "rules.txt",
            ])
            .is_ok_and(|s| s == "M  rules.txt\n")
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // The abort dialog asks first; Escape keeps the merge.
    gate.click("op-abort", cx).await?;
    gate.pause(Duration::from_millis(250), cx).await;
    shots(gate, "abort-confirm", cx).await?;
    gate.press_spec("escape", cx)?;
    anyhow::ensure!(git(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok());
    gate.click("delete-notes.txt", cx).await?;
    gate.wait_for(
        "kept deletion",
        |_| !wt.join("notes.txt").exists() && git(&["ls-files", "-u"]).is_ok_and(|s| s.is_empty()),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.pause(Duration::from_millis(500), cx).await;
    shots(gate, "ready-to-continue", cx).await?;
    gate.click("op-continue", cx).await?;
    gate.wait_for(
        "merge commit",
        |_| git(&["rev-parse", "-q", "--verify", "HEAD^2"]).is_ok(),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.pause(Duration::from_millis(500), cx).await;
    memory("before")?;
    for name in ["cover", "added"] {
        gate.click(&format!("sc-open-u-{name}.png"), cx).await?;
        gate.wait_for(
            "decoded image",
            |cx| {
                gate.window
                    .update(cx, |s, _, cx| {
                        s.tab_groups
                            .read(cx)
                            .active_review_text(cx)
                            .is_some_and(|t| t.contains("[image]"))
                    })
                    .unwrap_or(false)
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        // The header row loads separately from the two images.
        gate.pause(Duration::from_millis(300), cx).await;
        shots(gate, name, cx).await?;
        if name == "cover" {
            gate.click("diff-mode", cx).await?;
            shots(gate, "alternate", cx).await?;
            memory("with")?;
        }
        gate.window.update(cx, |s, _, cx| {
            s.tab_groups.update(cx, |t, cx| {
                let group = t.layout.focused_group_id;
                if let Some(id) = t.layout.groups[&group].active_tab_id {
                    t.force_close_tab(group, id, cx)
                }
            })
        })?;
        gate.frame(cx)?;
        gate.pause(Duration::from_millis(300), cx).await;
        if name == "cover" {
            memory("after")?
        }
    }
    Ok(())
}
