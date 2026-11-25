pub(crate) mod launch;
pub(crate) mod profiles;
mod setup;

use anyhow::{ensure, Context, Result};
use clap::Subcommand;
use profiles::Registry;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub enum Command {
    /// Initialize or reuse the local official-CLI profile registry
    Setup {
        /// Explicitly select a replacement official CLI executable
        #[arg(long)]
        binary: Option<PathBuf>,
    },
    /// Install the official CLI (interactive confirmation required)
    Install,
    List,
    Status {
        profile: Option<String>,
    },
    Add {
        profile: String,
    },
    Enable {
        profile: String,
    },
    Disable {
        profile: String,
    },
    Sync,
    Remove {
        profile: String,
    },
    Restore {
        profile: String,
    },
    Doctor {
        #[arg(long)]
        acp: bool,
    },
    /// Launch the official CLI in one profile
    Run {
        profile: String,
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// Launch an official ACP agent over stdio (not an HTTP model provider)
    Acp {
        profile: String,
    },
    /// Print a credentials-free local ACP launcher specification
    Launcher {
        profile: String,
        #[arg(long)]
        json: bool,
    },
    #[command(hide = true)]
    Inside {
        state: PathBuf,
        target: PathBuf,
        binary: PathBuf,
        fd: i32,
        user_ns: u64,
        mount_ns: u64,
        #[arg(last = true)]
        args: Vec<OsString>,
    },
}

pub fn run(command: Command, home: &Path) -> Result<()> {
    ensure!(
        cfg!(target_os = "linux"),
        "AGY profiles require Linux user/mount namespaces"
    );
    match command {
        Command::Inside {
            state,
            target,
            binary,
            fd,
            user_ns,
            mount_ns,
            args,
        } => return launch::inside(&state, &target, &binary, fd, (user_ns, mount_ns), &args),
        Command::Install => return setup::install(home),
        Command::Setup { binary } => {
            let selected = binary
                .map(|path| {
                    let text = path.to_str().context("executable path must be UTF-8")?;
                    find_binary(home, Some(text))
                })
                .transpose()?;
            let mut r = Registry::open_with_binary(
                home,
                true,
                true,
                selected.as_deref().and_then(Path::to_str),
            )?;
            if let Some(binary) = selected {
                r.data["agy_binary"] = serde_json::json!(binary);
            }
            find_binary(home, r.data["agy_binary"].as_str())?;
            r.save()?;
            println!("AGY registry ready. Add a profile with: gw agy-cli add NAME");
            return Ok(());
        }
        Command::Doctor { acp: true } => {
            let r = Registry::open(home, false, false)?;
            return launch::probe(&find_binary(home, r.data["agy_binary"].as_str())?);
        }
        _ => (),
    }
    let write = matches!(
        command,
        Command::Add { .. }
            | Command::Enable { .. }
            | Command::Disable { .. }
            | Command::Sync
            | Command::Remove { .. }
            | Command::Restore { .. }
            | Command::Run { .. }
            | Command::Acp { .. }
    );
    let mut r = Registry::open(home, write, false)?;
    match command {
        Command::List => r.describe(None),
        Command::Status { profile } => r.describe(profile.as_deref()),
        Command::Add { profile } => {
            r.add(&profile)?;
            println!("Profile ready. Sign in using the official CLI: gw agy-cli run {profile}");
            Ok(())
        }
        Command::Enable { profile } => r.enabled(&profile, true),
        Command::Disable { profile } => r.enabled(&profile, false),
        Command::Remove { profile } => r.move_profile(&profile, false),
        Command::Restore { profile } => r.move_profile(&profile, true),
        Command::Sync => {
            find_binary(home, r.data["agy_binary"].as_str())?;
            for n in r.data["profiles"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
            {
                if r.data["profiles"][&n]["enabled"].as_bool().unwrap_or(true) {
                    r.layout(&n)?;
                }
            }
            r.save()
        }
        Command::Run { profile, args } => launch::run_profile(r, &profile, &args),
        Command::Acp { profile } => {
            launch::run_profile(r, &profile, &["acp".into(), "--stdio".into()])
        }
        Command::Launcher { profile, json } => {
            let s = r.state(&profile, true)?;
            ensure!(s.is_dir(), "profile state missing; run gw agy-cli sync");
            find_binary(home, r.data["agy_binary"].as_str())?;
            let spec = serde_json::json!({"command":std::env::current_exe()?,"args":["agy-cli","acp",profile]});
            if json {
                println!("{}", serde_json::to_string(&spec)?);
            } else {
                println!("{}", serde_json::to_string_pretty(&spec)?);
            }
            Ok(())
        }
        Command::Doctor { acp: false } => {
            find_binary(home, r.data["agy_binary"].as_str())?;
            launch::namespace_check()?;
            for n in r.data["profiles"].as_object().unwrap().keys() {
                let s = r.state(n, false)?;
                ensure!(s.is_dir(), "profile state missing; run gw agy-cli sync");
                let _ = profiles::lock(&s.join(".running.lock"), false, true)?;
            }
            println!(
                "AGY executable, profile layouts and Linux namespaces ready; sign-in not checked"
            );
            Ok(())
        }
        _ => unreachable!(),
    }
}

pub(crate) fn find_binary(home: &Path, recorded: Option<&str>) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let candidates: Vec<PathBuf> = if let Some(p) = recorded {
        vec![p.into()]
    } else {
        let mut c = vec![home.join(".local/bin/agy")];
        if let Some(paths) = std::env::var_os("PATH") {
            c.extend(std::env::split_paths(&paths).map(|p| p.join("agy")));
        }
        c
    };
    for p in candidates {
        if let Ok(p) = p.canonicalize() {
            let m = p.metadata()?;
            if m.is_file() && m.permissions().mode() & 0o111 != 0 && p != std::env::current_exe()? {
                return Ok(p);
            }
        }
    }
    anyhow::bail!(
        "official AGY executable unavailable; install with gw agy-cli install if needed, then explicitly select it with gw agy-cli setup --binary PATH"
    )
}

pub fn offer_setup(home: &Path, yes: bool, dry_run: bool) -> Result<()> {
    use std::io::IsTerminal;
    if yes || dry_run || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(());
    }
    if !crate::ui::confirm("Set up the official Antigravity CLI profiles too?", false) {
        return Ok(());
    }
    if find_binary(home, None).is_err() {
        setup::install(home)?;
        if find_binary(home, None).is_err() {
            println!("AGY installation skipped; continuing model gateway setup");
            return Ok(());
        }
    }
    run(Command::Setup { binary: None }, home)
        .context("AGY setup failed; model gateway settings were not changed")?;
    println!("Use gw agy-cli list, gw agy-cli add NAME, then gw agy-cli launcher NAME --json for local ACP registration. AGY setup is independent of the model gateway setup that follows.");
    Ok(())
}
