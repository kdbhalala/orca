use super::*;
use orca_editor::Choice;
use std::fs;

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
pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "golden-conflict", cx)
        .await?;
    let wt = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join("golden-conflict");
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
        |_| git(&["status", "--porcelain", "--", "rules.txt"]).is_ok_and(|s| s == "M  rules.txt\n"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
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
        gate.frame(cx)?;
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
