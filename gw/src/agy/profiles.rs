use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub registry: &'static str,
    pub state: &'static str,
    pub binary_key: &'static str,
}
pub(crate) const AGY: Layout = Layout {
    registry: "agy-profiles",
    state: "antigravity-cli",
    binary_key: "agy_binary",
};
pub(crate) const KIRO: Layout = Layout {
    registry: "kiro-cli-profiles",
    state: "home",
    binary_key: "kiro_binary",
};

pub struct Registry {
    layout: Layout,
    pub home: PathBuf,
    pub dir: PathBuf,
    pub data: Value,
    _lock: Option<File>,
}

pub fn name(name: &str) -> Result<()> {
    ensure!(
        name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && !["agy", "agy-profile"].contains(&name),
        "invalid or reserved profile name"
    );
    Ok(())
}

// Reject symlinks at managed boundaries, not legitimate legacy links inside state.
pub fn safe(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "managed paths must be absolute");
    for c in path.components() {
        ensure!(
            !matches!(c, Component::ParentDir | Component::CurDir),
            "non-normal managed path"
        );
    }
    let mut part = PathBuf::new();
    for c in path.components() {
        part.push(c);
        match fs::symlink_metadata(&part) {
            Ok(m) => {
                ensure!(
                    !m.file_type().is_symlink(),
                    "symlink at managed path boundary"
                );
                // Root-owned ancestors (e.g. /home, /tmp) are allowed, but not foreign-user paths.
                ensure!(
                    m.uid() == unsafe { libc::geteuid() } || m.uid() == 0,
                    "foreign-owned managed path"
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn private_dir(path: &Path) -> Result<()> {
    safe(path)?;
    if !path.exists() {
        let parent = path.parent().context("directory has no parent")?;
        if !parent.exists() {
            private_dir(parent)?;
        }
        let mut b = fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700).create(path)?;
    }
    let m = fs::metadata(path)?;
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() },
        "managed directory must be owned by current user"
    );
    ensure!(
        m.mode() & 0o022 == 0,
        "managed directory is writable by another user"
    );
    Ok(())
}

pub fn lock(path: &Path, create: bool, exclusive: bool) -> Result<File> {
    safe(path)?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0,
        "unsafe lock file"
    );
    let op = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    ensure!(
        unsafe { libc::flock(f.as_raw_fd(), op | libc::LOCK_NB) } == 0,
        "profile or registry is busy"
    );
    Ok(f)
}

pub fn atomic(path: &Path, value: &Value) -> Result<()> {
    safe(path)?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)?;
    let result = (|| {
        use std::io::Write;
        f.write_all(&serde_json::to_vec_pretty(value)?)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(path.parent().context("missing parent")?)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn read_json(path: &Path) -> Result<Value> {
    safe(path)?;
    let m = fs::metadata(path)?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o022 == 0,
        "unsafe registry file"
    );
    ensure!(m.len() <= 4 * 1024 * 1024, "registry too large");
    // Do not include serde errors: malformed external data can contain secrets.
    serde_json::from_slice(&fs::read(path)?).map_err(|_| anyhow::anyhow!("malformed AGY registry"))
}

impl Registry {
    pub fn open(home: &Path, write: bool, initialize: bool) -> Result<Self> {
        Self::open_with_binary(home, write, initialize, None)
    }
    pub fn open_with_binary(
        home: &Path,
        write: bool,
        initialize: bool,
        binary: Option<&str>,
    ) -> Result<Self> {
        Self::open_layout(home, write, initialize, binary, AGY)
    }
    pub(crate) fn open_layout(
        home: &Path,
        write: bool,
        initialize: bool,
        binary: Option<&str>,
        layout: Layout,
    ) -> Result<Self> {
        let dir = home.join(".config").join(layout.registry);
        safe(&dir)?;
        if write {
            private_dir(&dir)?;
        }
        let guard = if write {
            Some(lock(&dir.join(".profiles.lock"), true, true)?)
        } else {
            None
        };
        ensure!(!dir.join(".gw-recovery.json").exists(), "interrupted profile move: inspect .gw-recovery.json and recover with one manager stopped before continuing");
        let path = dir.join("profiles.json");
        let mut data = if path.try_exists()? {
            read_json(&path)?
        } else {
            ensure!(initialize, "AGY setup missing; run gw agy-cli setup");
            json!({"version":1, (layout.binary_key): if layout.registry == AGY.registry {super::find_binary(home, binary)?} else {crate::kiro_cli::find_binary(home, binary)?},
                "state_root": home.join(".local/share").join(layout.registry).join("active"),
                "removed_root": home.join(".local/share").join(layout.registry).join("removed"),
                "shared_config": dir.join("shared"), "profiles":{}, "removed":{}})
        };
        if let Some(map) = data.as_object_mut() {
            map.entry("removed").or_insert_with(|| json!({}));
        }
        let reg = Self {
            layout,
            home: home.to_owned(),
            dir,
            data,
            _lock: guard,
        };
        reg.validate()?;
        Ok(reg)
    }
    pub fn root(&self, key: &str) -> Result<PathBuf> {
        let s = self.data[key].as_str().context("missing profile root")?;
        let p = if let Some(rest) = s.strip_prefix("~/") {
            self.home.join(rest)
        } else {
            PathBuf::from(s)
        };
        safe(&p)?;
        Ok(p)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.data["version"] == 1
                && self.data["profiles"].is_object()
                && self.data["removed"].is_object(),
            "unsupported or malformed AGY registry"
        );
        ensure!(
            self.data[self.layout.binary_key].is_string(),
            "missing AGY executable"
        );
        let a = self.root("state_root")?;
        let b = self.root("removed_root")?;
        let c = self.root("shared_config")?;
        let original = self.home.join(".gemini/antigravity-cli");
        for p in [&a, &b, &c] {
            ensure!(
                !self.home.starts_with(p) && !original.starts_with(p) && !p.starts_with(&original),
                "unsafe profile root"
            );
            for q in [&a, &b, &c] {
                if !std::ptr::eq(p, q) {
                    ensure!(
                        !p.starts_with(q) && !q.starts_with(p),
                        "overlapping profile roots"
                    );
                }
            }
        }
        for (n, meta) in self.data["profiles"].as_object().unwrap() {
            name(n)?;
            ensure!(
                meta.is_object() && meta.get("enabled").is_none_or(Value::is_boolean),
                "invalid profile metadata"
            );
            safe(&a.join(n).join(self.layout.state))?;
        }
        for (n, snapshots) in self.data["removed"].as_object().unwrap() {
            name(n)?;
            for snapshot in snapshots.as_array().context("invalid archive list")? {
                let p = Path::new(snapshot["path"].as_str().context("invalid archive path")?);
                safe(p)?;
                ensure!(
                    p.parent() == Some(b.as_path()),
                    "archive outside removed root"
                );
                ensure!(snapshot["profile"].is_object(), "invalid archive metadata");
            }
        }
        Ok(())
    }
    pub fn save(&self) -> Result<()> {
        ensure!(self._lock.is_some(), "registry update needs lock");
        self.validate()?;
        atomic(&self.dir.join("profiles.json"), &self.data)
    }
    pub fn state(&self, n: &str, enabled: bool) -> Result<PathBuf> {
        name(n)?;
        let m = self.data["profiles"]
            .get(n)
            .context("unknown AGY profile")?;
        ensure!(
            !enabled || m["enabled"].as_bool().unwrap_or(true),
            "AGY profile is disabled"
        );
        let state = self.root("state_root")?.join(n).join(self.layout.state);
        safe(&state)?;
        Ok(state)
    }
    pub fn layout(&self, n: &str) -> Result<()> {
        let state = self.state(n, false)?;
        private_dir(&state)?;
        let _guard = lock(&state.join(".running.lock"), true, true)?;
        let settings = state.join("settings.json");
        if fs::symlink_metadata(&settings).is_err() {
            atomic(&settings, &json!({}))?;
        }
        Ok(())
    }
    pub fn add(&mut self, n: &str) -> Result<()> {
        name(n)?;
        ensure!(
            self.data["profiles"].get(n).is_none(),
            "profile already exists"
        );
        let parent = self.root("state_root")?.join(n);
        ensure!(
            !parent.try_exists()?,
            "refusing to adopt orphan profile state"
        );
        self.data["profiles"][n] = json!({"created_at": timestamp(), "enabled":true});
        // Commit the name before creating state: a failed commit cannot leave
        // an unregistered directory. Interrupted layout is recoverable with sync.
        self.save()?;
        self.layout(n)
    }
    pub fn enabled(&mut self, n: &str, enabled: bool) -> Result<()> {
        let state = self.state(n, false)?;
        let _guard = lock(&state.join(".running.lock"), false, true)?;
        self.data["profiles"][n]["enabled"] = json!(enabled);
        self.save()
    }
    pub fn describe(&self, only: Option<&str>) -> Result<()> {
        if let Some(n) = only {
            self.state(n, false)?;
        }
        for (n, m) in self.data["profiles"].as_object().unwrap() {
            if only.is_some_and(|only| only != n) {
                continue;
            }
            let state = self.state(n, false)?;
            let running = if state.join(".running.lock").exists() {
                match lock(&state.join(".running.lock"), false, true) {
                    Ok(_) => "idle",
                    Err(_) => "busy or unsafe",
                }
            } else {
                "unknown"
            };
            println!(
                "{n}\t{}\t{}\t{running}",
                if m["enabled"].as_bool().unwrap_or(true) {
                    "enabled"
                } else {
                    "disabled"
                },
                if state.is_dir() { "ready" } else { "missing" }
            );
        }
        for (n, snapshots) in self.data["removed"].as_object().unwrap() {
            println!(
                "{n}\tarchived\t{} snapshot(s)",
                snapshots.as_array().unwrap().len()
            );
        }
        Ok(())
    }
    pub fn move_profile(&mut self, n: &str, restore: bool) -> Result<()> {
        name(n)?;
        let (source, target) = if restore {
            ensure!(
                self.data["profiles"].get(n).is_none(),
                "profile already active"
            );
            let snap = self.data["removed"][n]
                .as_array()
                .and_then(|a| a.last())
                .context("no archived profile")?;
            (
                PathBuf::from(snap["path"].as_str().context("invalid snapshot")?),
                self.root("state_root")?.join(n).join(self.layout.state),
            )
        } else {
            (
                self.state(n, false)?,
                self.root("removed_root")?.join(format!(
                    "{n}-{}-{}",
                    timestamp(),
                    std::process::id()
                )),
            )
        };
        safe(&source)?;
        safe(&target)?;
        ensure!(
            source.is_dir() && !target.try_exists()?,
            "state missing or destination already exists"
        );
        let _guard = lock(&source.join(".running.lock"), false, true)?;
        private_dir(target.parent().context("missing target parent")?)?;
        let journal = self.dir.join(".gw-recovery.json");
        atomic(
            &journal,
            &json!({"source":source,"target":target,"profile":n,"restore":restore}),
        )?;
        if let Err(e) = rename_noreplace(&source, &target) {
            fs::remove_file(&journal)?;
            return Err(e);
        }
        File::open(source.parent().context("missing source parent")?)?.sync_all()?;
        File::open(target.parent().context("missing destination parent")?)?.sync_all()?;
        if restore {
            let snapshots = self.data["removed"][n].as_array_mut().unwrap();
            let snap = snapshots.pop().unwrap();
            let empty = snapshots.is_empty();
            self.data["profiles"][n] = snap["profile"].clone();
            if empty {
                self.data["removed"].as_object_mut().unwrap().remove(n);
            }
        } else {
            let meta = self.data["profiles"]
                .as_object_mut()
                .unwrap()
                .remove(n)
                .unwrap();
            let removed = self.data["removed"].as_object_mut().unwrap();
            removed
                .entry(n)
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(json!({"archived_at":timestamp(),"path":target,"profile":meta}));
        }
        if let Err(e) = self.save() {
            // A failed fsync may mean the manifest replacement committed: never guess and roll back.
            bail!("profile move requires recovery; both state and journal retained: {e:#}");
        }
        if !restore {
            // Remove only our empty container, never recursively remove unexpected content.
            match fs::remove_dir(source.parent().context("missing profile container")?) {
                Ok(()) => File::open(self.root("state_root")?)?.sync_all()?,
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => (),
                Err(e) => return Err(e.into()),
            }
        }
        fs::remove_file(journal)?;
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

fn rename_noreplace(a: &Path, b: &Path) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let result = -1;
    ensure!(
        result == 0,
        "cannot atomically move state (no replacement or cross-device copy permitted): {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

pub fn timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    unsafe {
        libc::gmtime_r(&t, tm.as_mut_ptr());
        let tm = tm.assume_init();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}
