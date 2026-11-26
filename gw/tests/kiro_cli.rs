static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::{fs, path::PathBuf, process::Command};
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "kiro-cli-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join(".local/bin")).unwrap();
        let b = p.join(".local/bin/kiro-cli");
        fs::write(&b, "#!/bin/sh\nprintf '%s\\n' \"$HOME\"\n").unwrap();
        fs::set_permissions(b, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
    fn run(&self, a: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_gw"))
            .args(a)
            .env("HOME", &self.0)
            .env("GW_CONFIG", self.0.join("missing.toml"))
            .output()
            .unwrap()
    }
    fn ok(&self, a: &[&str]) -> std::process::Output {
        let o = self.run(a);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        o
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn native_kiro_cli_profiles_and_launcher() {
    let h = Home::new();
    h.ok(&["kiro-cli", "setup"]);
    h.ok(&["kiro-cli", "add", "kiro1"]);
    h.ok(&["kiro-cli", "add", "kiro2"]);
    let v: Value =
        serde_json::from_slice(&h.ok(&["kiro-cli", "launcher", "kiro1", "--json"]).stdout).unwrap();
    assert_eq!(v["args"], json!(["kiro-cli", "acp", "kiro1"]));
    let o = h.ok(&["kiro-cli", "run", "kiro1"]);
    let s = String::from_utf8(o.stdout).unwrap();
    assert!(s.contains("kiro-cli-profiles/active/kiro1/home"));
    h.ok(&["kiro-cli", "disable", "kiro1"]);
    assert!(!h.run(&["kiro-cli", "acp", "kiro1"]).status.success());
    h.ok(&["kiro-cli", "enable", "kiro1"]);
    h.ok(&["kiro-cli", "remove", "kiro1"]);
    h.ok(&["kiro-cli", "restore", "kiro1"]);
    assert!(!h.run(&["kiro-cli", "add", "../escape"]).status.success());
    assert!(!h.0.join(".config/gw").exists());
}

#[test]
fn telemetry_settings_and_credential_environment_are_isolated() {
    let h = Home::new();
    h.ok(&["kiro-cli", "setup"]);
    h.ok(&["kiro-cli", "add", "test"]);
    let home = h.0.join(".local/share/kiro-cli-profiles/active/test/home");
    let v: Value =
        serde_json::from_slice(&fs::read(home.join(".kiro/settings/cli.json")).unwrap()).unwrap();
    assert_eq!(v["telemetry.enabled"], false);
    assert_eq!(v["chat.enableAutoAgentUpgrade"], false);
    fs::write(
        h.0.join(".local/bin/kiro-cli"),
        concat!(
            "#!/bin/sh\n",
            "[ -z \"${AWS_ACCESS_KEY_ID+x}\" ] || exit 42\n",
            "[ \"$AWS_EC2_METADATA_DISABLED\" = true ] || exit 43\n",
            "[ -z \"${GEMINI_TELEMETRY_ENABLED+x}\" ] || exit 44\n",
            "[ -z \"${DBUS_SESSION_BUS_ADDRESS+x}\" ] || exit 45\n",
            "[ -z \"${OTEL_EXPORTER_OTLP_ENDPOINT+x}\" ] || exit 46\n",
            "printf '%s' \"$XDG_DATA_HOME\"\n",
        ),
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["kiro-cli", "run", "test"])
        .env("HOME", &h.0)
        .env("AWS_ACCESS_KEY_ID", "fixture-not-real")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/tmp/host-dbus")
        .env("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otel.example")
        .output()
        .unwrap();
    assert!(o.status.success(), "exit {:?}", o.status.code());
    assert_eq!(
        String::from_utf8(o.stdout).unwrap(),
        home.join("data").to_str().unwrap()
    );
    assert!(
        !h.0.join(".local/share/kiro-cli-profiles/mount-target")
            .exists(),
        "kiro-cli must not create AGY bind-mount targets"
    );
}

#[test]
fn supervisor_death_stops_profile_workload() {
    let h = Home::new();
    h.ok(&["kiro-cli", "setup"]);
    h.ok(&["kiro-cli", "add", "test"]);
    let b = h.0.join(".local/bin/kiro-cli");
    fs::write(
        &b,
        "#!/bin/sh\ntouch \"$HOME/ready\"\n(sleep 1; touch \"$HOME/leaked\") &\nwait\n",
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["kiro-cli", "run", "test"])
        .env("HOME", &h.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let home = h.0.join(".local/share/kiro-cli-profiles/active/test/home");
    let start = std::time::Instant::now();
    while !home.join("ready").exists() && start.elapsed() < std::time::Duration::from_secs(3) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(home.join("ready").exists());
    child.kill().unwrap();
    child.wait().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert!(!home.join("leaked").exists());
    h.ok(&["kiro-cli", "disable", "test"]);
}
