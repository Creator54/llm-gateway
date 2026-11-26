use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "gw-agy-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let h = Self(path);
        fs::create_dir_all(h.0.join(".local/bin")).unwrap();
        let bin = h.0.join(".local/bin/agy");
        fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        h
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gw"))
            .args(args)
            .env("HOME", &self.0)
            .env("GW_CONFIG", self.0.join("missing-gateway.toml"))
            .env("RUST_LOG", "trace")
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Output {
        let o = self.run(args);
        assert!(
            o.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&o.stderr)
        );
        o
    }
    fn manifest(&self) -> Value {
        serde_json::from_slice(
            &fs::read(self.0.join(".config/agy-profiles/profiles.json")).unwrap(),
        )
        .unwrap()
    }
    fn save(&self, v: &Value) {
        fs::write(
            self.0.join(".config/agy-profiles/profiles.json"),
            serde_json::to_vec(v).unwrap(),
        )
        .unwrap();
    }
    fn state(&self, name: &str) -> PathBuf {
        self.0
            .join(".local/share/agy-profiles/active")
            .join(name)
            .join("antigravity-cli")
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn local_management_preserves_v1_and_unknown_metadata() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    let mut m = h.manifest();
    m["custom"] = json!({"preserve": true});
    m["profiles"]["agy1"]["custom"] = json!(17);
    h.save(&m);
    h.ok(&["agy", "disable", "agy1"]);
    let m = h.manifest();
    assert_eq!(m["version"], 1);
    assert_eq!(m["custom"]["preserve"], true);
    assert_eq!(m["profiles"]["agy1"]["custom"], 17);
    assert_eq!(m["profiles"]["agy1"]["enabled"], false);
    assert!(!h.run(&["agy", "acp", "agy1"]).status.success());
    h.ok(&["agy", "enable", "agy1"]);
    assert_eq!(
        fs::metadata(h.state("agy1")).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(!h.state("agy1").join("plugins").exists());
    assert!(!h.0.join(".config/gw").exists());
}

#[test]
fn list_status_and_help_do_not_write_or_leak_config() {
    let h = Home::new();
    h.ok(&["agy", "--help"]);
    assert!(!h.0.join(".config").exists());
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    fs::remove_file(h.state("agy1").join(".running.lock")).unwrap();
    let before = h.manifest();
    h.ok(&["agy", "list"]);
    h.ok(&["agy", "status", "agy1"]);
    assert!(!h.state("agy1").join(".running.lock").exists());
    assert_eq!(before, h.manifest());
}

#[test]
fn invalid_names_or_orphan_state_are_not_adopted() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    for n in ["../escape", "agy", "agy-profile", "1bad", "a/b"] {
        assert!(!h.run(&["agy", "add", n]).status.success());
    }
    fs::create_dir_all(h.state("orphan")).unwrap();
    assert!(!h.run(&["agy", "add", "orphan"]).status.success());
    assert!(h.manifest()["profiles"].as_object().unwrap().is_empty());
}

#[test]
fn malformed_or_unsafe_registry_is_never_replaced() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let p = h.0.join(".config/agy-profiles/profiles.json");
    fs::write(&p, "broken registry").unwrap();
    assert!(!h.run(&["agy", "setup"]).status.success());
    assert_eq!(fs::read_to_string(&p).unwrap(), "broken registry");
    fs::remove_file(&p).unwrap();
    let target = h.0.join("untouched");
    fs::write(&target, "untouched").unwrap();
    symlink(&target, &p).unwrap();
    assert!(!h.run(&["agy", "setup"]).status.success());
    assert_eq!(fs::read_to_string(target).unwrap(), "untouched");
}

#[test]
fn archive_restore_preserves_state_and_legacy_metadata() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    fs::write(h.state("agy1").join("fixture"), "private-fixture").unwrap();
    h.ok(&["agy", "remove", "agy1"]);
    assert!(!h.state("agy1").exists());
    let m = h.manifest();
    assert!(m["profiles"].get("agy1").is_none());
    assert!(m["removed"]["agy1"][0]["path"].is_string());
    h.ok(&["agy", "restore", "agy1"]);
    assert_eq!(
        fs::read_to_string(h.state("agy1").join("fixture")).unwrap(),
        "private-fixture"
    );
    assert!(h.manifest()["removed"].get("agy1").is_none());
}

#[test]
fn launcher_is_exact_credentials_free_and_requires_enabled_profile() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy2"]);
    let o = h.ok(&["agy", "launcher", "agy2", "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["args"], json!(["agy-cli", "acp", "agy2"]));
    assert!(PathBuf::from(v["command"].as_str().unwrap()).is_absolute());
    assert_eq!(v.as_object().unwrap().len(), 2);
    h.ok(&["agy", "disable", "agy2"]);
    assert!(!h
        .run(&["agy", "launcher", "agy2", "--json"])
        .status
        .success());
}

#[test]
fn legacy_shared_lock_blocks_native_launch_and_mutations() {
    use std::os::fd::AsRawFd;
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    let f = fs::File::open(h.state("agy1").join(".running.lock")).unwrap();
    assert_eq!(
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) },
        0
    );
    for a in [
        vec!["agy", "run", "agy1"],
        vec!["agy", "disable", "agy1"],
        vec!["agy", "remove", "agy1"],
    ] {
        let o = h.run(&a);
        assert!(!o.status.success());
        assert!(String::from_utf8_lossy(&o.stderr).contains("busy"));
        assert!(o.stdout.is_empty());
    }
}

#[test]
fn conflicting_roots_and_profile_symlinks_fail_closed() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let mut m = h.manifest();
    m["removed_root"] = m["state_root"].clone();
    h.save(&m);
    assert!(!h.run(&["agy", "add", "agy1"]).status.success());
    m["removed_root"] = json!(h.0.join("removed"));
    h.save(&m);
    h.ok(&["agy", "add", "agy1"]);
    symlink(
        h.state("agy1").parent().unwrap(),
        h.state("agy2").parent().unwrap(),
    )
    .unwrap();
    assert!(!h.run(&["agy", "add", "agy2"]).status.success());
}

#[test]
fn install_never_runs_without_attended_confirmation() {
    let h = Home::new();
    // Remove fixture; no real installer/network is permissible in this test.
    fs::remove_file(h.0.join(".local/bin/agy")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "install"])
        .env("HOME", &h.0)
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(!h.0.join(".config/agy-profiles").exists());
}

fn namespaces_available() -> bool {
    Command::new("unshare")
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--net",
            "--",
            "true",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn real_namespace_launch_isolates_state_and_preserves_exit_code() {
    if !namespaces_available() {
        eprintln!("SKIP: namespaces unavailable");
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    h.ok(&["agy", "add", "agy2"]);
    let binary = h.0.join(".local/bin/agy");
    fs::write(&binary, "#!/bin/sh\ncat \"$HOME/.gemini/antigravity-cli/fixture\"\nprintf '\\n%s\\n' \"$1\"\nexit 23\n").unwrap();
    fs::write(h.state("agy1").join("fixture"), "one").unwrap();
    fs::write(h.state("agy2").join("fixture"), "two").unwrap();
    fs::create_dir_all(h.0.join(".gemini/antigravity-cli")).unwrap();
    fs::write(h.0.join(".gemini/antigravity-cli/fixture"), "base").unwrap();
    for (n, expected) in [("agy1", "one"), ("agy2", "two")] {
        let o = h.run(&["agy", "run", n, "--", "arg with space"]);
        assert_eq!(
            o.status.code(),
            Some(23),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&o.stdout),
            format!("{expected}\narg with space\n")
        );
    }
    assert_eq!(
        fs::read_to_string(h.0.join(".gemini/antigravity-cli/fixture")).unwrap(),
        "base"
    );
    h.ok(&["agy", "disable", "agy1"]); // exec exit released the lock
}

#[test]
fn acp_frames_and_permission_denial_round_trip_without_gateway_text() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    if !namespaces_available() {
        eprintln!("SKIP: namespaces unavailable");
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(python.status.success());
    let script = format!("#!{}\n", String::from_utf8(python.stdout).unwrap().trim());
    fs::write(h.0.join(".local/bin/agy"), script + r#"import sys,json
assert sys.argv[1:] == ['acp','--stdio']
m=json.loads(sys.stdin.readline())
print(json.dumps({'jsonrpc':'2.0','id':m['id'],'result':{'protocolVersion':1}}),flush=True)
print(json.dumps({'jsonrpc':'2.0','id':9,'method':'session/request_permission','params':{'options':[{'optionId':'deny','kind':'reject_once'}]}}),flush=True)
reply=json.loads(sys.stdin.readline())
print(json.dumps(reply),flush=True)
"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "acp", "agy1"])
        .env("HOME", &h.0)
        .env("GW_CONFIG", h.0.join("missing.toml"))
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":1}}}}").unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    let initialized: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(initialized["result"]["protocolVersion"], 1);
    line.clear();
    output.read_line(&mut line).unwrap();
    let permission: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(permission["method"], "session/request_permission");
    let denied = json!({"jsonrpc":"2.0","id":9,"result":{"outcome":{"outcome":"selected","optionId":"deny"}}});
    writeln!(input, "{denied}").unwrap();
    drop(input);
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), denied);
    assert!(child.wait().unwrap().success());
}

#[test]
fn interrupted_move_blocks_writes_and_launch_without_deleting_state() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    fs::write(h.0.join(".config/agy-profiles/.gw-recovery.json"), "{}").unwrap();
    for args in [
        vec!["agy", "add", "agy2"],
        vec!["agy", "acp", "agy1"],
        vec!["agy", "restore", "agy1"],
    ] {
        let o = h.run(&args);
        assert!(!o.status.success());
        assert!(o.stdout.is_empty());
    }
    assert!(h.state("agy1").is_dir());
}

#[test]
fn offline_doctor_checks_protocol_and_rejects_invalid_reply() {
    if !namespaces_available() {
        eprintln!("SKIP: namespaces unavailable");
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    fs::write(h.0.join(".local/bin/agy"), "#!/bin/sh\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}'\n").unwrap();
    h.ok(&["agy", "doctor", "--acp"]);
    fs::write(
        h.0.join(".local/bin/agy"),
        "#!/bin/sh\nprintf 'not-json\\n'\n",
    )
    .unwrap();
    let o = h.run(&["agy", "doctor", "--acp"]);
    assert!(!o.status.success());
    assert!(o.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&o.stderr).contains("not-json"));
}

#[test]
fn atomic_write_collision_does_not_delete_another_file() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "add", "agy1"])
        .env("HOME", &h.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(child.wait().unwrap().success());
    // A stale recovery record, unlike a temporary write file, must block all future mutations.
    fs::write(h.0.join(".config/agy-profiles/.gw-recovery.json"), "{}").unwrap();
    assert!(!h.run(&["agy", "sync"]).status.success());
    assert!(h.0.join(".config/agy-profiles/.gw-recovery.json").exists());
}

#[test]
fn legacy_registry_without_removed_and_custom_roots_round_trips() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let mut m = h.manifest();
    m.as_object_mut().unwrap().remove("removed");
    m["state_root"] = json!(h.0.join("custom/active"));
    m["removed_root"] = json!(h.0.join("custom/archive"));
    h.save(&m);
    h.ok(&["agy", "add", "agy1"]);
    assert!(h.0.join("custom/active/agy1/antigravity-cli").is_dir());
    assert!(h.manifest()["removed"].is_object());
}

#[test]
fn mount_namespace_failure_never_invokes_vendor_or_retains_lock() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    let tools = h.0.join("tools");
    fs::create_dir(&tools).unwrap();
    fs::write(tools.join("unshare"), "#!/bin/sh\nexit 77\n").unwrap();
    fs::set_permissions(tools.join("unshare"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        h.0.join(".local/bin/agy"),
        "#!/bin/sh\nprintf 'VENDOR MUST NOT RUN'\n",
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "acp", "agy1"])
        .env("HOME", &h.0)
        .env("PATH", tools)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(77));
    assert!(o.stdout.is_empty());
    h.ok(&["agy", "disable", "agy1"]);
}

#[test]
fn restore_collision_keeps_both_state_and_archive_metadata() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    h.ok(&["agy", "remove", "agy1"]);
    let before = h.manifest();
    fs::create_dir_all(h.state("agy1")).unwrap();
    fs::write(h.state("agy1").join("orphan"), "keep").unwrap();
    assert!(!h.run(&["agy", "restore", "agy1"]).status.success());
    assert_eq!(h.manifest(), before);
    assert!(h.state("agy1").join("orphan").exists());
}

#[test]
fn offline_probe_is_bounded_and_wrong_protocol_is_not_accepted() {
    if !namespaces_available() {
        eprintln!("SKIP: namespaces unavailable");
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    for script in [
        "#!/bin/sh\nread -r request\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":2}}'\n",
        "#!/bin/sh\nwhile :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done\n",
    ] {
        fs::write(h.0.join(".local/bin/agy"),script).unwrap();
        let o=h.run(&["agy","doctor","--acp"]); assert!(!o.status.success()); assert!(o.stdout.is_empty());
    }
}

#[test]
fn removed_profile_name_can_be_reused_without_touching_archive() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    fs::write(h.state("agy1").join("keep"), "archive").unwrap();
    h.ok(&["agy", "remove", "agy1"]);
    let before = h.manifest()["removed"].clone();
    h.ok(&["agy", "add", "agy1"]);
    assert_eq!(h.manifest()["removed"], before);
    assert!(!h.state("agy1").join("keep").exists());
}

#[test]
fn offline_initialize_keeps_transport_open_until_response() {
    if !namespaces_available() {
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let py = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let script = format!("#!{}\n", String::from_utf8(py.stdout).unwrap().trim())
        + r#"import sys,select,json
sys.stdin.readline()
if select.select([sys.stdin],[],[],0.1)[0]: sys.exit(4)
print(json.dumps({'jsonrpc':'2.0','id':1,'result':{'protocolVersion':1}}),flush=True)
"#;
    fs::write(h.0.join(".local/bin/agy"), script).unwrap();
    h.ok(&["agy", "doctor", "--acp"]);
}

#[test]
fn supervisor_holds_lock_even_if_vendor_closes_inherited_fds() {
    use std::time::{Duration, Instant};
    if !namespaces_available() {
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    let py = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let script = format!("#!{}\n", String::from_utf8(py.stdout).unwrap().trim())
        + r#"import os,time
os.closerange(3,1024)
open(os.path.join(os.environ['HOME'],'ready'),'w').close()
time.sleep(30)
"#;
    fs::write(h.0.join(".local/bin/agy"), script).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "acp", "agy1"])
        .env("HOME", &h.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !h.0.join("ready").exists() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.0.join("ready").exists());
    let busy = h.run(&["agy", "disable", "agy1"]);
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let _ = child.wait();
    assert!(!busy.status.success(), "vendor closing fds released lock");
    h.ok(&["agy", "disable", "agy1"]);
}

#[test]
fn telemetry_is_disabled_even_when_inherited_settings_enable_it() {
    if !namespaces_available() {
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    fs::write(
        h.0.join(".local/bin/agy"),
        r#"#!/bin/sh
[ "$GEMINI_TELEMETRY_ENABLED" = false ] || exit 41
[ -z "${GEMINI_TELEMETRY_TARGET+x}" ] || exit 42
[ -z "${GEMINI_TELEMETRY_OUTFILE+x}" ] || exit 43
if [ "$HOME" != "$FIXTURE_HOME" ]; then
read -r request
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
fi
"#,
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "run", "agy1"])
        .env("HOME", &h.0)
        .env("FIXTURE_HOME", &h.0)
        .env("GEMINI_TELEMETRY_ENABLED", "true")
        .env("GEMINI_TELEMETRY_TARGET", "local")
        .env("GEMINI_TELEMETRY_OUTFILE", h.0.join("must-not-exist.json"))
        .output()
        .unwrap();
    assert!(o.status.success(), "exit {:?}", o.status.code());
    h.ok(&["agy", "doctor", "--acp"]);
    assert!(!h.0.join("must-not-exist.json").exists());
}

#[test]
fn sync_preserves_recorded_executable_and_rejects_missing_one() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let custom = h.0.join("custom-agy");
    fs::write(&custom, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&custom, fs::Permissions::from_mode(0o700)).unwrap();
    let mut m = h.manifest();
    m["agy_binary"] = json!(custom);
    h.save(&m);
    h.ok(&["agy", "sync"]);
    assert_eq!(h.manifest()["agy_binary"], json!(custom));
    fs::remove_file(custom).unwrap();
    assert!(!h.run(&["agy", "sync"]).status.success());
    assert_eq!(h.manifest()["agy_binary"], m["agy_binary"]);
}

#[test]
fn failed_add_registry_write_leaves_no_orphan_and_retry_succeeds() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let o = Command::new("sh")
        .args([
            "-c",
            "touch \"$HOME/.config/agy-profiles/profiles.tmp-$$\"; exec \"$1\" agy add test",
            "sh",
            env!("CARGO_BIN_EXE_gw"),
        ])
        .env("HOME", &h.0)
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(!h.state("test").exists());
    h.ok(&["agy", "add", "test"]);
}

#[test]
fn term_reaches_vendor_and_lock_is_held_during_cleanup() {
    use std::time::{Duration, Instant};
    if !namespaces_available() {
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "test"]);
    let py = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    let script = format!("#!{}\n", String::from_utf8(py.stdout).unwrap().trim())
        + r#"import os,signal,time
h=os.environ['HOME']
def stop(*args):
 open(h+'/cleaning','w').close()
 time.sleep(.4)
 open(h+'/cleaned','w').close()
 raise SystemExit(0)
signal.signal(signal.SIGTERM,stop)
open(h+'/ready','w').close()
while True: time.sleep(.02)
"#;
    fs::write(h.0.join(".local/bin/agy"), script).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "run", "test"])
        .env("HOME", &h.0)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !h.0.join("ready").exists() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.0.join("ready").exists());
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let start = Instant::now();
    while !h.0.join("cleaning").exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let busy = h.run(&["agy", "disable", "test"]);
    let _ = child.wait();
    assert!(
        h.0.join("cleaned").exists(),
        "vendor did not receive graceful termination"
    );
    assert!(!busy.status.success(), "lock released during cleanup");
    h.ok(&["agy", "disable", "test"]);
}

#[test]
fn setup_explicit_binary_recovers_without_switching_on_sync() {
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    let mut m = h.manifest();
    m["agy_binary"] = json!(h.0.join("gone"));
    h.save(&m);
    let binary = h.0.join("replacement");
    fs::rename(h.0.join(".local/bin/agy"), &binary).unwrap();
    h.ok(&["agy", "setup", "--binary", binary.to_str().unwrap()]);
    assert_eq!(h.manifest()["agy_binary"], json!(binary));
    h.ok(&["agy", "sync"]);
    let before = h.manifest();
    assert!(!h
        .run(&["agy", "setup", "--binary", "/missing-agy"])
        .status
        .success());
    assert_eq!(h.manifest(), before);
    let fresh = Home::new();
    fs::remove_file(fresh.0.join(".local/bin/agy")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "setup", "--binary", binary.to_str().unwrap()])
        .env("HOME", &fresh.0)
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn startup_cancellation_aborts_before_agent_launch() {
    use std::time::{Duration, Instant};
    if !namespaces_available() {
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "test"]);
    let py = Command::new("python3")
        .args(["-c", "import sys;print(sys.executable)"])
        .output()
        .unwrap();
    let py = String::from_utf8(py.stdout).unwrap();
    let py = py.trim();
    let real = Command::new("sh")
        .args(["-c", "command -v unshare"])
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap();
    let tools = h.0.join("tools");
    fs::create_dir(&tools).unwrap();
    let wrapper=format!("#!{py}\nimport os,time\nopen(os.environ['HOME']+'/waiting','w').close()\ntime.sleep(.3)\nos.execv({:?},[{:?}]+__import__('sys').argv[1:])\n",real.trim(),real.trim());
    fs::write(tools.join("unshare"), wrapper).unwrap();
    fs::set_permissions(tools.join("unshare"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(h.0.join(".local/bin/agy"),format!("#!{py}\nimport signal,time,os\ndef stop(*a):\n open(os.environ['HOME']+'/cleaned','w').close()\n raise SystemExit(0)\nsignal.signal(signal.SIGTERM,stop)\nopen(os.environ['HOME']+'/vendor-started','w').close()\nwhile True: time.sleep(.01)\n")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "run", "test"])
        .env("HOME", &h.0)
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(tools)
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )
            .unwrap(),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !h.0.join("waiting").exists() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.0.join("waiting").exists());
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let _ = child.wait();
    assert!(
        !h.0.join("vendor-started").exists(),
        "agent launched after startup cancellation"
    );
    h.ok(&["agy", "disable", "test"]);
}

#[test]
fn canonical_cli_name_and_legacy_alias_share_registry() {
    let h = Home::new();
    h.ok(&["agy-cli", "setup"]);
    h.ok(&["agy-cli", "add", "test"]);
    h.ok(&["agy", "status", "test"]);
    let help = h.ok(&["--help"]);
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(!help.contains("agy-cli"));
    assert!(!help.contains("kiro-cli"));
    for cmd in ["agy-cli", "agy"] {
        let o = h.ok(&[cmd, "launcher", "test", "--json"]);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["args"], json!(["agy-cli", "acp", "test"]));
    }
}

#[test]
fn agy_isolates_xdg_directories_per_profile() {
    if !namespaces_available() {
        eprintln!("SKIP: namespaces unavailable");
        return;
    }
    let h = Home::new();
    h.ok(&["agy", "setup"]);
    h.ok(&["agy", "add", "agy1"]);
    h.ok(&["agy", "add", "agy2"]);
    let binary = h.0.join(".local/bin/agy");
    fs::write(
        &binary,
        r#"#!/bin/sh
printf '%s\n' "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
printf '%s' "$1" > "$XDG_CONFIG_HOME/marker"
"#,
    )
    .unwrap();
    let expected_root = h.0.join(".gemini/antigravity-cli/.xdg");
    let o1 = Command::new(env!("CARGO_BIN_EXE_gw"))
        .args(["agy", "run", "agy1", "--", "one"])
        .env("HOME", &h.0)
        .env("XDG_CONFIG_HOME", h.0.join("host-config"))
        .output()
        .unwrap();
    assert!(
        o1.status.success(),
        "{}",
        String::from_utf8_lossy(&o1.stderr)
    );
    let lines: Vec<&str> = std::str::from_utf8(&o1.stdout).unwrap().lines().collect();
    assert_eq!(
        lines,
        [
            expected_root.join("config").to_str().unwrap(),
            expected_root.join("data").to_str().unwrap(),
            expected_root.join("state").to_str().unwrap(),
            expected_root.join("cache").to_str().unwrap(),
            expected_root.join("runtime").to_str().unwrap(),
        ]
    );
    h.ok(&["agy", "run", "agy2", "--", "two"]);
    assert_eq!(
        fs::read_to_string(h.state("agy1").join(".xdg/config/marker")).unwrap(),
        "one"
    );
    assert_eq!(
        fs::read_to_string(h.state("agy2").join(".xdg/config/marker")).unwrap(),
        "two"
    );
    assert!(!h.0.join("host-config").exists());
}
