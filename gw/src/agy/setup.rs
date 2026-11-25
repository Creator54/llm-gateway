use super::launch::Scratch;
use anyhow::{ensure, Context, Result};
use std::io::IsTerminal;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn install(home: &Path) -> Result<()> {
    if super::find_binary(home, None).is_ok() {
        println!("AGY already installed; not reinstalling");
        return Ok(());
    }
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "AGY installation requires an attended terminal; no installer was run"
    );
    if !crate::ui::confirm(
        "Download and execute Google's official Antigravity CLI installer?",
        false,
    ) {
        return Ok(());
    }
    let scratch = Scratch::new()?;
    let script = scratch.0.join("install.sh");
    let status = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "120",
            "--output",
        ])
        .arg(&script)
        .arg("https://antigravity.google/cli/install.sh")
        .stdin(Stdio::null())
        .status()
        .context("could not download official installer")?;
    ensure!(
        status.success(),
        "official installer download failed; nothing executed"
    );
    let status = Command::new("bash")
        .arg(&script)
        .env("HOME", home)
        .status()?;
    ensure!(
        status.success(),
        "official installer failed; profile registry not changed"
    );
    super::find_binary(home, None)?;
    println!("Official AGY CLI installed; no login or profile changes performed");
    Ok(())
}
