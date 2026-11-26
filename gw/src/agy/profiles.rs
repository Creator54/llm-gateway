use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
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

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    pub path: String,
    pub profile: ProfileMeta,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u64,
    pub state_root: String,
    pub removed_root: String,
    pub shared_config: String,
    pub profiles: BTreeMap<String, ProfileMeta>,
    #[serde(default)]
    pub removed: BTreeMap<String, Vec<Snapshot>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

pub struct Registry {
    layout: Layout,
    pub home: PathBuf,
    pub dir: PathBuf,
    pub data: Manifest,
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

pub fn atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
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

fn read_manifest(path: &Path) -> Result<Manifest> {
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

fn path_string(path: &Path, label: &str) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("{label} path must be UTF-8"))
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
        let data = if path.try_exists()? {
            read_manifest(&path)?
        } else {
            ensure!(initialize, "AGY setup missing; run gw agy-cli setup");
            let exe = if layout.registry == AGY.registry {
                super::find_binary(home, binary)?
            } else {
                crate::kiro_cli::find_binary(home, binary)?
            };
            let mut extra = Map::new();
            extra.insert(
                layout.binary_key.to_owned(),
                Value::String(path_string(&exe, "executable")?),
            );
            Manifest {
                version: 1,
                state_root: path_string(
                    &home
                        .join(".local/share")
                        .join(layout.registry)
                        .join("active"),
                    "state_root",
                )?,
                removed_root: path_string(
                    &home
                        .join(".local/share")
                        .join(layout.registry)
                        .join("removed"),
                    "removed_root",
                )?,
                shared_config: path_string(&dir.join("shared"), "shared_config")?,
                profiles: BTreeMap::new(),
                removed: BTreeMap::new(),
                extra,
            }
        };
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

    pub fn binary(&self) -> Option<&str> {
        self.data
            .extra
            .get(self.layout.binary_key)
            .and_then(Value::as_str)
    }

    pub fn set_binary(&mut self, path: &Path) -> Result<()> {
        let text = path_string(path, "executable")?;
        self.data
            .extra
            .insert(self.layout.binary_key.to_owned(), Value::String(text));
        Ok(())
    }

    fn expand_root(&self, raw: &str) -> Result<PathBuf> {
        let p = if let Some(rest) = raw.strip_prefix("~/") {
            self.home.join(rest)
        } else {
            PathBuf::from(raw)
        };
        safe(&p)?;
        Ok(p)
    }

    fn state_root(&self) -> Result<PathBuf> {
        self.expand_root(&self.data.state_root)
    }

    fn removed_root(&self) -> Result<PathBuf> {
        self.expand_root(&self.data.removed_root)
    }

    fn shared_config(&self) -> Result<PathBuf> {
        self.expand_root(&self.data.shared_config)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.data.version == 1,
            "unsupported or malformed AGY registry"
        );
        ensure!(self.binary().is_some(), "missing AGY executable");
        let a = self.state_root()?;
        let b = self.removed_root()?;
        let c = self.shared_config()?;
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
        for n in self.data.profiles.keys() {
            name(n)?;
            safe(&a.join(n).join(self.layout.state))?;
        }
        for (n, snapshots) in &self.data.removed {
            name(n)?;
            for snapshot in snapshots {
                let p = Path::new(&snapshot.path);
                safe(p)?;
                ensure!(
                    p.parent() == Some(b.as_path()),
                    "archive outside removed root"
                );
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
        let m = self.data.profiles.get(n).context("unknown AGY profile")?;
        ensure!(!enabled || m.enabled, "AGY profile is disabled");
        let state = self.state_root()?.join(n).join(self.layout.state);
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
            !self.data.profiles.contains_key(n),
            "profile already exists"
        );
        let parent = self.state_root()?.join(n);
        ensure!(
            !parent.try_exists()?,
            "refusing to adopt orphan profile state"
        );
        self.data.profiles.insert(
            n.to_owned(),
            ProfileMeta {
                created_at: Some(timestamp()),
                enabled: true,
                extra: Map::new(),
            },
        );
        // Commit the name before creating state: a failed commit cannot leave
        // an unregistered directory. Interrupted layout is recoverable with sync.
        self.save()?;
        self.layout(n)
    }
    pub fn enabled(&mut self, n: &str, enabled: bool) -> Result<()> {
        let state = self.state(n, false)?;
        let _guard = lock(&state.join(".running.lock"), false, true)?;
        let meta = self
            .data
            .profiles
            .get_mut(n)
            .context("unknown AGY profile")?;
        meta.enabled = enabled;
        self.save()
    }
    pub fn describe(&self, only: Option<&str>) -> Result<()> {
        if let Some(n) = only {
            self.state(n, false)?;
        }
        for (n, m) in &self.data.profiles {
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
                if m.enabled { "enabled" } else { "disabled" },
                if state.is_dir() { "ready" } else { "missing" }
            );
        }
        for (n, snapshots) in &self.data.removed {
            println!("{n}\tarchived\t{} snapshot(s)", snapshots.len());
        }
        Ok(())
    }
    pub fn move_profile(&mut self, n: &str, restore: bool) -> Result<()> {
        name(n)?;
        let (source, target) = if restore {
            ensure!(
                !self.data.profiles.contains_key(n),
                "profile already active"
            );
            let snap = self
                .data
                .removed
                .get(n)
                .and_then(|a| a.last())
                .context("no archived profile")?;
            (
                PathBuf::from(&snap.path),
                self.state_root()?.join(n).join(self.layout.state),
            )
        } else {
            (
                self.state(n, false)?,
                self.removed_root()?
                    .join(format!("{n}-{}-{}", timestamp(), std::process::id())),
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
            let snapshots = self
                .data
                .removed
                .get_mut(n)
                .context("no archived profile")?;
            let snap = snapshots.pop().context("no archived profile")?;
            let empty = snapshots.is_empty();
            self.data.profiles.insert(n.to_owned(), snap.profile);
            if empty {
                self.data.removed.remove(n);
            }
        } else {
            let meta = self
                .data
                .profiles
                .remove(n)
                .context("unknown AGY profile")?;
            let path = path_string(&target, "archive")?;
            self.data
                .removed
                .entry(n.to_owned())
                .or_default()
                .push(Snapshot {
                    archived_at: Some(timestamp()),
                    path,
                    profile: meta,
                    extra: Map::new(),
                });
        }
        if let Err(e) = self.save() {
            // A failed fsync may mean the manifest replacement committed: never guess and roll back.
            bail!("profile move requires recovery; both state and journal retained: {e:#}");
        }
        if !restore {
            // Remove only our empty container, never recursively remove unexpected content.
            match fs::remove_dir(source.parent().context("missing profile container")?) {
                Ok(()) => File::open(self.state_root()?)?.sync_all()?,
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
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_utc(secs)
}

fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

#[cfg(test)]
mod tests {
    use super::format_utc;

    #[test]
    fn formats_utc_timestamps_without_libc() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(format_utc(1_767_225_600), "2026-01-01T00:00:00Z");
    }
}
