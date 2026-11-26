use super::profiles::{self, Registry};
use anyhow::{ensure, Context, Result};
use std::ffi::{CString, OsString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn run_profile(registry: Registry, name: &str, args: &[OsString]) -> Result<()> {
    let state = registry.state(name, true)?;
    ensure!(state.is_dir(), "profile state missing; run gw agy-cli sync");
    let lock = profiles::lock(&state.join(".running.lock"), false, true)?;
    let binary = super::find_binary(&registry.home, registry.binary())?;
    let xdg = state.join(".xdg");
    profiles::private_dir(&xdg)?;
    for dir in ["config", "data", "state", "cache", "runtime"] {
        profiles::private_dir(&xdg.join(dir))?;
    }
    let target = registry.home.join(".gemini/antigravity-cli");
    profiles::private_dir(&target)?;
    drop(registry);
    isolated(&state, &target, &binary, lock, args)
}

fn set_pdeathsig(command: &mut Command) {
    // Preserve the foreground process group for interactive login. The PID namespace
    // and unshare's --kill-child tear down descendants when the supervisor exits.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn isolated(
    state: &Path,
    target: &Path,
    binary: &Path,
    lock: File,
    args: &[OsString],
) -> Result<()> {
    let fd = lock.as_raw_fd();
    ensure!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == 0,
        "cannot inherit profile lock"
    );
    let mut command = Command::new("unshare");
    command
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--pid",
            "--fork",
            "--kill-child=SIGKILL",
            "--propagation",
            "private",
            "--",
        ])
        .arg(std::env::current_exe()?)
        .args(["agy-cli", "inside"])
        .arg(state)
        .arg(target)
        .arg(binary)
        .arg(fd.to_string())
        .arg(fs::metadata("/proc/self/ns/user")?.ino().to_string())
        .arg(fs::metadata("/proc/self/ns/mnt")?.ino().to_string())
        .arg("--")
        .args(args)
        .env_remove("AGY_PROFILE_NAME")
        .env_remove("AGY_PROFILE_LOCK_FD");
    set_pdeathsig(&mut command);
    supervise(command, lock, true)
}

/// Run a CLI binary in its own user+PID namespace without AGY's mount handoff.
pub(crate) fn run_in_pid_ns(
    binary: &Path,
    args: &[OsString],
    env_set: &[(&str, OsString)],
    env_remove: &[&str],
    lock: File,
) -> Result<()> {
    let mut command = Command::new("unshare");
    command
        .args([
            "--user",
            "--map-root-user",
            "--pid",
            "--fork",
            "--kill-child=SIGKILL",
            "--",
        ])
        .arg(binary)
        .args(args);
    for key in env_remove {
        command.env_remove(key);
    }
    for (key, val) in env_set {
        command.env(key, val);
    }
    set_pdeathsig(&mut command);
    supervise(command, lock, true)
}

pub(crate) fn supervise(mut command: Command, lock: File, namespace: bool) -> Result<()> {
    static SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    extern "C" fn forward(signal: i32) {
        SIGNAL.store(signal, std::sync::atomic::Ordering::Relaxed);
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe {
            libc::signal(signal, forward as *const () as libc::sighandler_t);
        }
    }
    let mut child = command
        .spawn()
        .context("could not start isolated AGY profile")?;
    // The parent retains the lock independently of descriptor handling in the vendor CLI.
    let mut terminating = None;
    let mut pending_signal = 0;
    let mut signalled = std::collections::HashSet::new();
    let status = loop {
        let signal = SIGNAL.swap(0, std::sync::atomic::Ordering::Relaxed);
        if signal != 0 {
            pending_signal = signal;
            signalled.clear();
            terminating.get_or_insert_with(Instant::now);
        }
        if pending_signal != 0 {
            // Retain cancellation across startup until the namespace child appears.
            // Signal the namespace init (the vendor), not unshare: terminating
            // unshare triggers --kill-child immediately and skips vendor cleanup.
            let children = if !namespace {
                child.id().to_string()
            } else {
                match fs::read_to_string(format!("/proc/{0}/task/{0}/children", child.id())) {
                    Ok(children) => children,
                    Err(error) => {
                        // Keep the lock until teardown even if /proc becomes unavailable.
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(error)
                            .context("cannot find isolated agent for graceful shutdown");
                    }
                }
            };
            if children.trim().is_empty() {
                // No namespace init exists yet: abort the launcher rather than
                // allowing an agent to start after cancellation.
                let _ = child.kill();
                break child.wait()?;
            }
            for pid in children
                .split_whitespace()
                .filter_map(|p| p.parse::<i32>().ok())
            {
                if signalled.insert(pid) {
                    unsafe {
                        libc::kill(pid, pending_signal);
                    }
                }
            }
        }
        if terminating.is_some_and(|start| start.elapsed() > Duration::from_secs(2)) {
            unsafe {
                libc::kill(child.id() as i32, libc::SIGKILL);
            }
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(lock);
    use std::os::unix::process::ExitStatusExt;
    if let Some(signal) = status.signal() {
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }
    std::process::exit(status.code().unwrap_or(1))
}

pub fn inside(
    state: &Path,
    target: &Path,
    binary: &Path,
    fd: i32,
    parent_ns: (u64, u64),
    args: &[OsString],
) -> Result<()> {
    ensure!(fd >= 3, "missing inherited profile lock");
    // This internal entry requires a fresh user+mount namespace and the exact inherited lock.
    let own_user = fs::metadata("/proc/self/ns/user")?;
    ensure!(
        own_user.ino() != parent_ns.0,
        "profile handoff requires a fresh user namespace"
    );
    let own_mount = fs::metadata("/proc/self/ns/mnt")?;
    ensure!(
        own_mount.ino() != parent_ns.1,
        "profile handoff requires a fresh mount namespace"
    );
    // Ownership of host ancestors is unmapped inside the user namespace; identity was
    // checked before handoff. Still reject path redirection before mounting.
    ensure!(
        state.canonicalize()? == state && target.canonicalize()? == target,
        "redirected profile path"
    );
    ensure!(
        state.is_dir() && target.is_dir() && state != target,
        "invalid profile mount"
    );
    let inherited = fs::metadata(format!("/proc/self/fd/{fd}"))?;
    let expected = fs::metadata(state.join(".running.lock"))?;
    ensure!(
        inherited.dev() == expected.dev() && inherited.ino() == expected.ino(),
        "inherited lock does not match profile"
    );
    ensure!(
        unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "profile lock unavailable"
    );
    let source = CString::new(state.as_os_str().as_bytes())?;
    let dest = CString::new(target.as_os_str().as_bytes())?;
    ensure!(
        unsafe {
            libc::mount(
                source.as_ptr(),
                dest.as_ptr(),
                std::ptr::null(),
                libc::MS_BIND,
                std::ptr::null(),
            )
        } == 0,
        "profile bind mount failed"
    );
    ensure!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
        "cannot isolate vendor descriptors"
    );
    let mut cmd = Command::new(binary);
    disable_telemetry(&mut cmd);
    let xdg = target.join(".xdg");
    for (key, dir) in [
        ("CONFIG", "config"),
        ("DATA", "data"),
        ("STATE", "state"),
        ("CACHE", "cache"),
    ] {
        cmd.env(format!("XDG_{key}_HOME"), xdg.join(dir));
    }
    cmd.env("XDG_RUNTIME_DIR", xdg.join("runtime"));
    cmd.args(args)
        .env_remove("GNOME_KEYRING_CONTROL")
        .env_remove("GNOME_KEYRING_PID")
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("DBUS_SESSION_BUS_ADDRESS");
    Err(cmd.exec()).context("could not execute official AGY CLI")
}

fn disable_telemetry(command: &mut Command) {
    command
        .env("GEMINI_TELEMETRY_ENABLED", "false")
        .env_remove("GEMINI_TELEMETRY_TARGET")
        .env_remove("GEMINI_TELEMETRY_OUTFILE")
        .env_remove("GEMINI_TELEMETRY_OTLP_ENDPOINT")
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .env_remove("OTEL_EXPORTER_OTLP_HEADERS");
}

pub fn namespace_check() -> Result<()> {
    let s = Command::new("unshare")
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--net",
            "--propagation",
            "private",
            "--",
            "true",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    ensure!(
        s.success(),
        "Linux user/mount/network namespaces unavailable"
    );
    Ok(())
}

pub struct Scratch(pub std::path::PathBuf);
impl Scratch {
    pub fn new() -> Result<Self> {
        let mut bytes = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("gw-agy-{name}"));
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn probe(binary: &Path) -> Result<()> {
    probe_args(
        binary,
        &["acp", "--stdio"],
        &[("GEMINI_TELEMETRY_ENABLED", "false")],
    )
}

pub(crate) fn probe_args(binary: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Result<()> {
    namespace_check()?;
    let scratch = Scratch::new()?;
    let mut cmd = Command::new("unshare");
    cmd.args(["--user", "--map-root-user", "--net", "--"])
        .arg(binary)
        .args(args)
        .env_clear()
        .env("HOME", &scratch.0)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LANG", "C")
        .current_dir(&scratch.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in ["CONFIG", "DATA", "CACHE", "STATE"] {
        cmd.env(
            format!("XDG_{key}_HOME"),
            scratch.0.join(key.to_lowercase()),
        );
    }
    cmd.env("XDG_RUNTIME_DIR", scratch.0.join("runtime"));
    for &(key, val) in extra_env {
        cmd.env(key, val);
    }
    // A process group lets timeout cleanup include children launched by the CLI.
    cmd.process_group(0);
    let mut child = cmd.spawn().context("could not start offline ACP probe")?;
    let result = (|| -> Result<()> {
        let mut input = child.stdin.take().context("missing probe stdin")?;
        input.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{},\"clientInfo\":{\"name\":\"gw-offline-probe\",\"version\":\"0.1.0\"}}}\n")?;
        let _input = input;
        let mut output = child.stdout.take().context("missing probe stdout")?;
        let fd = output.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        ensure!(
            flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0,
            "cannot bound probe output"
        );
        let start = Instant::now();
        let mut buf = Vec::new();
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "offline ACP initialize timed out"
            );
            let mut bytes = [0u8; 4096];
            match output.read(&mut bytes) {
                Ok(0) => anyhow::bail!("offline ACP exited without a valid initialize response"),
                Ok(n) => buf.extend_from_slice(&bytes[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
            ensure!(buf.len() <= 64 * 1024, "offline ACP response exceeds limit");
            while let Some(end) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<_> = buf.drain(..=end).collect();
                let v: serde_json::Value = serde_json::from_slice(&line)
                    .map_err(|_| anyhow::anyhow!("offline ACP returned invalid JSON"))?;
                if v["id"] == 1 {
                    ensure!(
                        v["jsonrpc"] == "2.0"
                            && v["result"]["protocolVersion"] == 1
                            && v.get("error").is_none(),
                        "offline ACP initialize failed or protocol unsupported"
                    );
                    return Ok(());
                }
            }
        }
    })();
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    result?;
    println!("Offline ACP initialize verified (protocol 1); login, tools and inference not tested");
    Ok(())
}
