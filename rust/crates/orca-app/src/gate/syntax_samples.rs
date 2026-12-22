use super::*;
impl Gate {
    pub(super) async fn syntax_samples(
        &self,
        shots: bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        for (ext, sample) in [
            (
                "rs",
                "// Calculate a subtotal\npub fn subtotal(prices: &[u32]) -> u32 {\n    prices.iter().sum::<u32>() + 10\n}\n",
            ),
            (
                "tsx",
                "type Props = { title: string };\nexport function Label({ title }: Props) {\n  return <span className=\"label\">{title}</span>;\n}\n",
            ),
            (
                "py",
                "# Convert seconds to minutes\ndef minutes(seconds: float) -> float:\n    return seconds / 60\n",
            ),
            (
                "md",
                "# Quick start\n\nUse **Rust** with `cargo`.\n\n~~~rust\nfn main() { println!(\"Hello\"); }\n~~~\n",
            ),
            (
                "yaml",
                "# Test workflow\nname: Verify\njobs:\n  build:\n    runs-on: macos-latest\n    steps:\n      - run: cargo test\n",
            ),
        ] {
            let name = format!("sample.{ext}");
            let path = std::env::current_dir()?.join(&name);
            std::fs::write(&path, sample)?;
            self.tab(
                name,
                WorkbenchTabKind::Editor,
                |cx| {
                    cx.new(|cx| Editor::open(Arc::new(Disk(path)), ext.into(), cx))
                        .into()
                },
                cx,
            )
            .await?;
            if shots {
                for (dark, theme) in [(true, "dark"), (false, "light")] {
                    self.window
                        .update(cx, |shell, w, cx| shell.set_theme(dark, w, cx))?;
                    self.frame(cx)?;
                    self.pause(Duration::from_millis(100), cx).await;
                    self.frame(cx)?;
                    self.shot(&format!("{ext}-{theme}"), cx)?;
                }
            }
        }
        if !shots {
            self.pause(Duration::from_secs(2), cx).await;
        }
        Ok(())
    }
}
