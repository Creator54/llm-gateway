//! Official local Kiro CLI sessions; unrelated to the HTTP Kiro provider.
use crate::agy::{
    profiles::{Registry, KIRO},
    Command,
};
use anyhow::{ensure, Context, Result};
use std::os::unix::fs::PermissionsExt;
use std::{
    path::{Path, PathBuf},
    process::Command as Process,
};

pub(crate) fn find_binary(home: &Path, recorded: Option<&str>) -> Result<PathBuf> {
    let paths = if let Some(p) = recorded {
        vec![PathBuf::from(p)]
    } else {
        let mut p = vec![home.join(".local/bin/kiro-cli")];
        if let Some(path) = std::env::var_os("PATH") {
            p.extend(std::env::split_paths(&path).map(|p| p.join("kiro-cli")));
        }
        p
    };
    for p in paths {
        if let Ok(p) = p.canonicalize() {
            let m = p.metadata()?;
            if m.is_file() && m.permissions().mode() & 0o111 != 0 && p != std::env::current_exe()? {
                return Ok(p);
            }
        }
    }
    anyhow::bail!("Kiro CLI unavailable; install the official CLI, then select it with gw kiro-cli setup --binary PATH")
}

pub fn run(command: Command, home: &Path) -> Result<()> {
    ensure!(
        cfg!(target_os = "linux"),
        "isolated Kiro CLI profiles currently require Linux"
    );
    let mut r=match command {
        Command::Setup {ref binary} => {
            let existing = if binary.is_none() && home.join(".config/kiro-cli-profiles/profiles.json").try_exists()? { Some(Registry::open_layout(home, false, false, None, KIRO)?) } else { None };
            let recorded = binary.as_deref().and_then(Path::to_str).or_else(|| existing.as_ref().and_then(|r| r.data["kiro_binary"].as_str()));
            let p=find_binary(home,recorded)?;
            let mut r=Registry::open_layout(home,true,true,p.to_str(),KIRO)?;
            r.data["kiro_binary"]=serde_json::json!(p); r.save()?;
            println!("Kiro CLI registry ready; add a fresh profile with gw kiro-cli add NAME");return Ok(());
        }
        Command::Install => anyhow::bail!("Install the official Kiro CLI using https://kiro.dev/docs/cli/installation/ then run gw kiro-cli setup; no installer was executed"),
        Command::Inside {..} => anyhow::bail!("Kiro CLI does not use the AGY namespace handoff"),
        _ => Registry::open_layout(home,!matches!(command,Command::List|Command::Status{..}|Command::Launcher{..}|Command::Doctor{..}),false,None,KIRO)?,
    };
    match command {
        Command::List => r.describe(None),
        Command::Status { profile } => r.describe(profile.as_deref()),
        Command::Add { profile } => {
            r.add(&profile)?;
            configure(&r.state(&profile, false)?)?;
            println!("Sign in using gw kiro-cli run {profile} -- login");
            Ok(())
        }
        Command::Enable { profile } => r.enabled(&profile, true),
        Command::Disable { profile } => r.enabled(&profile, false),
        Command::Remove { profile } => r.move_profile(&profile, false),
        Command::Restore { profile } => r.move_profile(&profile, true),
        Command::Sync => {
            find_binary(home, r.data["kiro_binary"].as_str())?;
            for n in r.data["profiles"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
            {
                r.layout(&n)?;
            }
            r.save()
        }
        Command::Launcher { profile, .. } => {
            ensure!(r.state(&profile, true)?.is_dir(), "missing profile layout");
            find_binary(home, r.data["kiro_binary"].as_str())?;
            println!(
                "{}",
                serde_json::json!({"command":std::env::current_exe()?,"args":["kiro-cli","acp",profile]})
            );
            Ok(())
        }
        Command::Doctor { acp } => {
            let binary = find_binary(home, r.data["kiro_binary"].as_str())?;
            if acp {
                return crate::agy::launch::probe_args(&binary, &["acp"]);
            }
            ensure!(binary.is_file(), "missing Kiro CLI");
            r.describe(None)
        }
        Command::Run { profile, args } => launch(r, &profile, &args),
        Command::Acp { profile } => launch(r, &profile, &["acp".into()]),
        _ => unreachable!(),
    }
}
fn launch(r: Registry, name: &str, args: &[std::ffi::OsString]) -> Result<()> {
    use crate::agy::profiles::{lock, private_dir};
    let home = r.state(name, true)?;
    ensure!(home.is_dir(), "missing profile; run gw kiro-cli sync");
    let guard = lock(&home.join(".running.lock"), false, true)?;
    let binary = find_binary(&r.home, r.data["kiro_binary"].as_str())?;
    for dir in ["config", "data", "state", "cache", "runtime"] {
        private_dir(&home.join(dir))?;
    }
    configure(&home)?;
    // Official CLI discovery is HOME/XDG-based. Never inherit another account's AWS auth.
    let mut c = Process::new(binary);
    c.args(args).env("HOME", &home);
    for (key, dir) in [
        ("CONFIG", "config"),
        ("DATA", "data"),
        ("STATE", "state"),
        ("CACHE", "cache"),
    ] {
        c.env(format!("XDG_{key}_HOME"), home.join(dir));
    }
    c.env("XDG_RUNTIME_DIR", home.join("runtime"));
    for key in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_PROFILE",
        "AWS_DEFAULT_PROFILE",
        "AWS_CONFIG_FILE",
        "AWS_SHARED_CREDENTIALS_FILE",
        "AWS_WEB_IDENTITY_TOKEN_FILE",
        "AWS_ROLE_ARN",
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "KIRO_CHAT_LOG_FILE",
    ] {
        c.env_remove(key);
    }
    c.env("AWS_EC2_METADATA_DISABLED", "true");
    let env: Vec<_> = c
        .get_envs()
        .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
        .collect();
    let target = r.home.join(".local/share/kiro-cli-profiles/mount-target");
    private_dir(&target)?;
    drop(r);
    crate::agy::launch::isolated(&home, &target, c.get_program().as_ref(), guard, args, &env)
        .context("Kiro CLI launch failed")
}

fn configure(home: &Path) -> Result<()> {
    use crate::agy::profiles::{atomic, private_dir, safe};
    let dir = home.join(".kiro/settings");
    private_dir(&dir)?;
    let file = dir.join("cli.json");
    safe(&file)?;
    let mut data: serde_json::Value = if file.exists() {
        let bytes = std::fs::read(&file)?;
        ensure!(bytes.len() <= 1024 * 1024, "Kiro settings too large");
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("malformed Kiro settings"))?
    } else {
        serde_json::json!({})
    };
    ensure!(data.is_object(), "invalid Kiro settings");
    data["telemetry.enabled"] = serde_json::json!(false);
    data["chat.enableAutoAgentUpgrade"] = serde_json::json!(false);
    atomic(&file, &data)
}

pub fn offer_setup(home: &Path, yes: bool, dry_run: bool) -> Result<()> {
    use std::io::IsTerminal;
    if yes || dry_run || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(());
    }
    if crate::ui::confirm("Set up separate official Kiro CLI profiles?", false) {
        run(Command::Setup { binary: None }, home)?;
    }
    Ok(())
}
