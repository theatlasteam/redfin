//! Pure-Rust, zero-`sudo` Debian 13 (`trixie`) package resolver, downloader,
//! `.deb` (`ar` + `tar.{xz,zst,gz}`) extractor with `/usr`-merge handling,
//! busybox symlink generator, and ELF32/ELF64 `DT_NEEDED` auditor.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::{Archive, EntryType};
use xz2::read::XzDecoder;
use zstd::stream::read::Decoder as ZstdDecoder;

use crate::FwError;

/// Default Debian mirror URL.
pub const DEFAULT_DEBIAN_MIRROR: &str = "http://deb.debian.org/debian";
/// Default Debian suite (Debian 13).
pub const DEFAULT_DEBIAN_SUITE: &str = "trixie";

/// Default runtime package exclusions (non-shared-lib daemons/docs only).
/// Never excludes `libflite1` or any shared library required by WPE WebKit.
pub const DEFAULT_RUNTIME_EXCLUDES: &[&str] = &[
    "systemd",
    "systemd-sysv",
    "udev",
    "init",
    "man-db",
    "info",
    "locales",
    "dbus-user-session",
    "libpam-systemd",
    "debconf",
    "adduser",
    "sensible-utils",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "cron",
    "logrotate",
    "perl",
    "perl-base",
    "dconf-service",
    "gnome-keyring",
];

/// Root packages for the `-dev` header/pkg-config harvest profile.
pub const HEADERS_ROOT_PACKAGES: &[&str] = &[
    "libwpewebkit-2.0-dev",
    "libwpebackend-fdo-1.0-dev",
    "libwpe-1.0-dev",
    "libglib2.0-dev",
    "libwayland-dev",
    "libegl-dev",
    "libgles-dev",
];

/// Root packages for the WPE WebKit runtime rootfs profile.
pub const RUNTIME_ROOT_PACKAGES: &[&str] = &[
    "libc6",
    "libstdc++6",
    "libgcc-s1",
    "libwpewebkit-2.0-1",
    "gstreamer1.0-plugins-base",
    "gstreamer1.0-plugins-good",
    "libwpebackend-fdo-1.0-1",
    "libwpe-1.0-1",
    "libwayland-server0",
    "libwayland-client0",
    "libwayland-egl1",
    "libgles2",
    "libegl1",
    "libegl-mesa0",
    "libgl1-mesa-dri",
    "mesa-libgallium",
    "libglib2.0-0t64",
    "glib-networking",
    "wpasupplicant",
    "fonts-dejavu-core",
    "fontconfig",
    "fontconfig-config",
    "ca-certificates",
    "gsettings-desktop-schemas",
    "shared-mime-info",
    "busybox-static",
];

const BUSYBOX_SYMLINKS: &[&str] = &[
    "sh", "ls", "cat", "dmesg", "mount", "umount", "ip", "ps", "grep", "sed", "awk", "mkdir", "rm",
    "ln", "chmod", "sleep", "ping", "udhcpc", "echo", "cp", "mv", "df", "free", "uname", "id",
    "ifconfig", "route", "kill", "killall", "touch", "head", "tail", "wc", "env",
];

const ELF_AUDIT_SEEDS: &[&str] = &[
    "libWPEWebKit-2.0.so.1",
    "libWPEBackend-fdo-1.0.so.1",
    "libwpe-1.0.so.1",
    "libGLESv2.so.2",
    "libEGL.so.1",
    "WPEWebProcess",
    "WPENetworkProcess",
    "wpa_supplicant",
];

/// Debian harvest profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HarvestProfile {
    Headers,
    Runtime,
}

/// Configuration for [`harvest_debian_packages`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarvestConfig {
    pub arch: String,
    pub profile: HarvestProfile,
    pub out_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub mirror: String,
    pub suite: String,
    pub extra_packages: Vec<String>,
    pub excludes: Vec<String>,
    pub strip_docs: bool,
    pub audit_elf: bool,
}

impl HarvestConfig {
    pub fn new(arch: impl Into<String>, profile: HarvestProfile, out_dir: PathBuf) -> Self {
        let strip_docs = profile == HarvestProfile::Runtime;
        let audit_elf = profile == HarvestProfile::Runtime;
        let excludes = if profile == HarvestProfile::Runtime {
            DEFAULT_RUNTIME_EXCLUDES
                .iter()
                .map(|s| s.to_string())
                .collect()
        } else {
            Vec::new()
        };
        Self {
            arch: arch.into(),
            profile,
            out_dir,
            cache_dir: PathBuf::from("build/deb-cache"),
            mirror: DEFAULT_DEBIAN_MIRROR.to_string(),
            suite: DEFAULT_DEBIAN_SUITE.to_string(),
            extra_packages: Vec::new(),
            excludes,
            strip_docs,
            audit_elf,
        }
    }
}

/// Parsed stanza from a Debian `Packages` index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DebPackage {
    pub package: String,
    pub version: String,
    pub architecture: String,
    pub depends: String,
    pub pre_depends: String,
    pub provides: String,
    pub filename: String,
    pub size: u64,
    pub sha256: String,
}

/// Missing shared library entry reported by [`audit_rootfs_elf`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSoname {
    pub needed_by: String,
    pub soname: String,
    pub suggested_packages: Vec<String>,
}

/// Result of pure-Rust ELF `DT_NEEDED` dependency audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ElfAuditReport {
    pub checked: Vec<String>,
    pub missing: Vec<MissingSoname>,
}

/// Summary returned by [`harvest_debian_packages`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarvestReport {
    pub arch: String,
    pub multiarch: String,
    pub profile: HarvestProfile,
    pub packages_selected: Vec<String>,
    pub packages_downloaded: usize,
    pub packages_cached: usize,
    pub files_extracted: usize,
    pub symlinks_created: usize,
    pub busybox_links: usize,
    pub elf_audit: Option<ElfAuditReport>,
}

/// Maps Debian architecture name (`arm64`, `armhf`, `amd64`) to its multiarch triplet.
pub fn debian_multiarch(arch: &str) -> Result<&'static str, FwError> {
    match arch {
        "arm64" => Ok("aarch64-linux-gnu"),
        "armhf" => Ok("arm-linux-gnueabihf"),
        "amd64" => Ok("x86_64-linux-gnu"),
        other => Err(FwError::Harvest(format!(
            "unsupported Debian arch '{other}' (expected arm64, armhf, or amd64)"
        ))),
    }
}

/// Parses RFC-822 stanzas from a Debian `Packages` text index.
pub fn parse_packages_index(text: &str) -> Vec<DebPackage> {
    let mut pkgs = Vec::new();
    let mut cur = DebPackage::default();
    let mut last_field: Option<&'static str> = None;

    let flush = |pkgs: &mut Vec<DebPackage>, cur: &mut DebPackage| {
        if !cur.package.is_empty() && !cur.filename.is_empty() {
            pkgs.push(std::mem::take(cur));
        } else {
            *cur = DebPackage::default();
        }
    };

    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut pkgs, &mut cur);
            last_field = None;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            let cont = line.trim();
            match last_field {
                Some("Depends") => {
                    cur.depends.push(' ');
                    cur.depends.push_str(cont);
                }
                Some("Pre-Depends") => {
                    cur.pre_depends.push(' ');
                    cur.pre_depends.push_str(cont);
                }
                Some("Provides") => {
                    cur.provides.push(' ');
                    cur.provides.push_str(cont);
                }
                _ => {}
            }
            continue;
        }
        if let Some((key, val)) = line.split_once(':') {
            let key = key.trim();
            let val = val.trim();
            match key {
                "Package" => {
                    cur.package = val.to_string();
                    last_field = Some("Package");
                }
                "Version" => {
                    cur.version = val.to_string();
                    last_field = Some("Version");
                }
                "Architecture" => {
                    cur.architecture = val.to_string();
                    last_field = Some("Architecture");
                }
                "Depends" => {
                    cur.depends = val.to_string();
                    last_field = Some("Depends");
                }
                "Pre-Depends" => {
                    cur.pre_depends = val.to_string();
                    last_field = Some("Pre-Depends");
                }
                "Provides" => {
                    cur.provides = val.to_string();
                    last_field = Some("Provides");
                }
                "Filename" => {
                    cur.filename = val.to_string();
                    last_field = Some("Filename");
                }
                "Size" => {
                    cur.size = val.parse().unwrap_or(0);
                    last_field = Some("Size");
                }
                "SHA256" => {
                    cur.sha256 = val.to_ascii_lowercase();
                    last_field = Some("SHA256");
                }
                _ => {
                    last_field = None;
                }
            }
        }
    }
    flush(&mut pkgs, &mut cur);
    pkgs
}

/// Parses a Debian dependency list (comma-separated clauses, `|` alternatives),
/// stripping version constraints `(...)` and arch qualifiers (`:any`, `:native`).
pub fn parse_dep_list(raw: &str) -> Vec<Vec<String>> {
    let mut clauses = Vec::new();
    for clause in raw.split(',') {
        let mut alts = Vec::new();
        for alt in clause.split('|') {
            let name = strip_dep_atom(alt);
            if !name.is_empty() {
                alts.push(name);
            }
        }
        if !alts.is_empty() {
            clauses.push(alts);
        }
    }
    clauses
}

fn strip_dep_atom(atom: &str) -> String {
    let mut s = atom.trim();
    if let Some(idx) = s.find('(') {
        s = s[..idx].trim();
    }
    if let Some(idx) = s.find('[') {
        s = s[..idx].trim();
    }
    if let Some(idx) = s.find(':') {
        s = s[..idx].trim();
    }
    s.to_string()
}

/// Resolves transitive `Depends` + `Pre-Depends` using `Provides` virtual
/// packages, alternative selection, and configurable exclusions.
pub fn resolve_packages<'a>(
    index: &'a [DebPackage],
    roots: &[String],
    excludes: &HashSet<String>,
    headers_only: bool,
) -> Result<Vec<&'a DebPackage>, FwError> {
    let mut by_name: HashMap<&str, usize> = HashMap::with_capacity(index.len());
    let mut provides_map: HashMap<String, Vec<usize>> = HashMap::new();

    for (i, pkg) in index.iter().enumerate() {
        by_name.entry(pkg.package.as_str()).or_insert(i);
        if !pkg.provides.is_empty() {
            for clause in pkg.provides.split(',') {
                let vname = strip_dep_atom(clause);
                if !vname.is_empty() {
                    provides_map.entry(vname).or_default().push(i);
                }
            }
        }
    }

    let mut selected_idx: BTreeSet<usize> = BTreeSet::new();
    let mut selected_names: HashSet<String> = HashSet::new();
    let mut selected_virtuals: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<usize> = VecDeque::new();

    let enqueue_idx = |idx: usize,
                       selected_idx: &mut BTreeSet<usize>,
                       selected_names: &mut HashSet<String>,
                       selected_virtuals: &mut HashSet<String>,
                       queue: &mut VecDeque<usize>| {
        if selected_idx.insert(idx) {
            let pkg = &index[idx];
            selected_names.insert(pkg.package.clone());
            for clause in pkg.provides.split(',') {
                let vname = strip_dep_atom(clause);
                if !vname.is_empty() {
                    selected_virtuals.insert(vname);
                }
            }
            queue.push_back(idx);
        }
    };

    for root in roots {
        if let Some(&idx) = by_name.get(root.as_str()) {
            enqueue_idx(
                idx,
                &mut selected_idx,
                &mut selected_names,
                &mut selected_virtuals,
                &mut queue,
            );
        } else if let Some(providers) = provides_map.get(root) {
            if let Some(&idx) = providers.first() {
                enqueue_idx(
                    idx,
                    &mut selected_idx,
                    &mut selected_names,
                    &mut selected_virtuals,
                    &mut queue,
                );
            }
        } else {
            return Err(FwError::Harvest(format!(
                "root package '{root}' not found in Packages index"
            )));
        }
    }

    while let Some(cur_idx) = queue.pop_front() {
        let pkg = &index[cur_idx];
        let mut clauses = parse_dep_list(&pkg.pre_depends);
        clauses.extend(parse_dep_list(&pkg.depends));

        for alts in clauses {
            // Already satisfied?
            if alts
                .iter()
                .any(|a| selected_names.contains(a) || selected_virtuals.contains(a))
            {
                continue;
            }
            // In headers-only mode, only chase header/pkg-config deps.
            let candidate_alts: Vec<&String> = if headers_only {
                alts.iter().filter(|a| is_header_dep_name(a)).collect()
            } else {
                alts.iter().collect()
            };
            if candidate_alts.is_empty() {
                continue;
            }
            // Pick first non-excluded real package or virtual provider.
            let mut chosen: Option<usize> = None;
            for alt in &candidate_alts {
                if excludes.contains(alt.as_str()) {
                    continue;
                }
                if let Some(&idx) = by_name.get(alt.as_str()) {
                    chosen = Some(idx);
                    break;
                }
                if let Some(providers) = provides_map.get(alt.as_str()) {
                    if let Some(&idx) = providers
                        .iter()
                        .find(|&&i| !excludes.contains(index[i].package.as_str()))
                    {
                        chosen = Some(idx);
                        break;
                    }
                }
            }
            if let Some(idx) = chosen {
                enqueue_idx(
                    idx,
                    &mut selected_idx,
                    &mut selected_names,
                    &mut selected_virtuals,
                    &mut queue,
                );
            }
        }
    }

    let mut out: Vec<&'a DebPackage> = selected_idx.into_iter().map(|i| &index[i]).collect();
    out.sort_by(|a, b| a.package.cmp(&b.package));
    Ok(out)
}

fn is_header_dep_name(name: &str) -> bool {
    name.ends_with("-dev")
        || matches!(name, "pkgconf" | "pkg-config" | "xtrans-dev")
        || name.starts_with("libwpe")
        || name.starts_with("libglib2.0-dev")
        || name.starts_with("libwayland-dev")
        || name.starts_with("libegl-dev")
        || name.starts_with("libgles-dev")
}

/// Reads a single named member from a Unix `ar` archive (used for `.deb` files).
///
/// Matches the exact member name or prefix when `member_prefix` ends with `'.'`
/// (for example `"data.tar."` matching `data.tar.xz` / `data.tar.zst` / `data.tar.gz`).
pub fn read_ar_member(ar_bytes: &[u8], member_prefix: &str) -> Result<(String, Vec<u8>), FwError> {
    const AR_MAGIC: &[u8; 8] = b"!<arch>\n";
    if ar_bytes.len() < AR_MAGIC.len() || &ar_bytes[..8] != AR_MAGIC {
        return Err(FwError::Harvest(
            "invalid .deb ar archive magic".to_string(),
        ));
    }
    let mut pos = 8usize;
    while pos + 60 <= ar_bytes.len() {
        let hdr = &ar_bytes[pos..pos + 60];
        if &hdr[58..60] != b"`\n" {
            return Err(FwError::Harvest(format!(
                "invalid ar header terminator at offset {pos}"
            )));
        }
        let raw_name = std::str::from_utf8(&hdr[0..16])
            .map_err(|_| FwError::Harvest("invalid UTF-8 in ar member name".to_string()))?;
        let name = raw_name.trim().trim_end_matches('/');
        let raw_size = std::str::from_utf8(&hdr[48..58])
            .map_err(|_| FwError::Harvest("invalid UTF-8 in ar member size".to_string()))?;
        let size: usize = raw_size
            .trim()
            .parse()
            .map_err(|e| FwError::Harvest(format!("invalid ar member size '{raw_size}': {e}")))?;
        pos += 60;
        if pos + size > ar_bytes.len() {
            return Err(FwError::Harvest(format!(
                "truncated ar member '{name}' (need {size} bytes)"
            )));
        }
        let payload = &ar_bytes[pos..pos + size];
        if name == member_prefix || (member_prefix.ends_with('.') && name.starts_with(member_prefix))
        {
            return Ok((name.to_string(), payload.to_vec()));
        }
        pos += size;
        if !size.is_multiple_of(2) && pos < ar_bytes.len() {
            pos += 1;
        }
    }
    Err(FwError::Harvest(format!(
        "ar member matching '{member_prefix}' not found"
    )))
}

/// Normalizes a relative archive path for Debian `/usr`-merge.
///
/// If `out_dir/lib`, `out_dir/bin`, `out_dir/sbin`, or `out_dir/lib64` is a
/// symlink pointing to `usr/<top>`, rewrites `<top>/...` -> `usr/<top>/...`.
/// Returns `None` for empty root entries and rejects `..` traversal.
pub fn normalize_usr_merge_path(out_dir: &Path, raw: &Path) -> Result<Option<PathBuf>, FwError> {
    let mut parts: Vec<String> = Vec::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir | Component::RootDir => {}
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::ParentDir | Component::Prefix(_) => {
                return Err(FwError::Harvest(format!(
                    "unsafe path traversal in deb archive: '{}'",
                    raw.display()
                )));
            }
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    if matches!(parts[0].as_str(), "bin" | "sbin" | "lib" | "lib64") {
        let top = out_dir.join(&parts[0]);
        if let Ok(meta) = fs::symlink_metadata(&top) {
            if meta.file_type().is_symlink() {
                if let Ok(target) = fs::read_link(&top) {
                    let t_str = target.to_string_lossy();
                    let t_clean = t_str.trim_start_matches('/').trim_end_matches('/');
                    let mut rewritten = PathBuf::from(t_clean);
                    for p in &parts[1..] {
                        rewritten.push(p);
                    }
                    return Ok(Some(rewritten));
                }
            }
        }
    }
    let mut out = PathBuf::new();
    for p in parts {
        out.push(p);
    }
    Ok(Some(out))
}

fn should_strip_doc_path(rel: &Path) -> bool {
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.starts_with("usr/share/doc/")
        || s.starts_with("usr/share/man/")
        || s.starts_with("usr/share/info/")
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix("usr/share/locale/") {
        if let Some(lang) = rest.split('/').next() {
            if !lang.is_empty() && !lang.starts_with("en") && lang != "locale.alias" {
                return true;
            }
        }
    }
    false
}

fn ensure_usr_merge_layout(out_dir: &Path, arch: &str) -> Result<(), FwError> {
    fs::create_dir_all(out_dir.join("usr/bin"))?;
    fs::create_dir_all(out_dir.join("usr/sbin"))?;
    fs::create_dir_all(out_dir.join("usr/lib"))?;
    if arch == "amd64" {
        fs::create_dir_all(out_dir.join("usr/lib64"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let mut links = vec![("bin", "usr/bin"), ("sbin", "usr/sbin"), ("lib", "usr/lib")];
        if arch == "amd64" {
            links.push(("lib64", "usr/lib64"));
        }
        for (name, target) in links {
            let p = out_dir.join(name);
            if fs::symlink_metadata(&p).is_err() {
                symlink(target, &p)?;
            }
        }
    }
    Ok(())
}

fn remove_existing_leaf(path: &Path) -> Result<(), FwError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_dir() {
            // Keep existing directories.
            return Ok(());
        }
        fs::remove_file(path)?;
    }
    Ok(())
}

fn extract_tar_reader<R: Read>(
    reader: R,
    out_dir: &Path,
    strip_docs: bool,
) -> Result<(usize, usize), FwError> {
    let mut archive = Archive::new(reader);
    let mut files = 0usize;
    let mut symlinks = 0usize;

    for entry_res in archive
        .entries()
        .map_err(|e| FwError::Harvest(format!("failed to read data.tar entries: {e}")))?
    {
        let mut entry = entry_res
            .map_err(|e| FwError::Harvest(format!("failed to read data.tar entry: {e}")))?;
        let raw_path = entry
            .path()
            .map_err(|e| FwError::Harvest(format!("invalid path in data.tar: {e}")))?
            .into_owned();
        let Some(rel) = normalize_usr_merge_path(out_dir, &raw_path)? else {
            continue;
        };
        if strip_docs && should_strip_doc_path(&rel) {
            continue;
        }
        let dst = out_dir.join(&rel);
        let etype = entry.header().entry_type();
        let mode = entry.header().mode().unwrap_or(0o644) & 0o7777;

        match etype {
            EntryType::Directory => {
                // If an existing symlink (e.g. /usr-merge) sits here, leave it alone.
                if let Ok(meta) = fs::symlink_metadata(&dst) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                }
                fs::create_dir_all(&dst)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    // Keep owner rwx so subsequent extractions never fail on 0o555 dirs.
                    let dir_mode = mode | 0o700;
                    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(dir_mode));
                }
            }
            EntryType::Regular => {
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                remove_existing_leaf(&dst)?;
                let mut out_f = File::create(&dst)?;
                std::io::copy(&mut entry, &mut out_f)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(mode));
                }
                files += 1;
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name()
                    .map_err(|e| FwError::Harvest(format!("failed to read symlink target: {e}")))?
                    .ok_or_else(|| {
                        FwError::Harvest(format!("missing symlink target for '{}'", rel.display()))
                    })?
                    .into_owned();
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                remove_existing_leaf(&dst)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::symlink;
                    symlink(&target, &dst)?;
                }
                symlinks += 1;
            }
            EntryType::Link => {
                let target_raw = entry
                    .link_name()
                    .map_err(|e| FwError::Harvest(format!("failed to read hardlink target: {e}")))?
                    .ok_or_else(|| {
                        FwError::Harvest(format!("missing hardlink target for '{}'", rel.display()))
                    })?
                    .into_owned();
                if let Some(target_rel) = normalize_usr_merge_path(out_dir, &target_raw)? {
                    let src = out_dir.join(target_rel);
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    remove_existing_leaf(&dst)?;
                    if src.exists() {
                        if fs::hard_link(&src, &dst).is_err() {
                            fs::copy(&src, &dst)?;
                        }
                        files += 1;
                    }
                }
            }
            _ => {}
        }
    }
    Ok((files, symlinks))
}

fn extract_deb_bytes(
    deb_bytes: &[u8],
    out_dir: &Path,
    strip_docs: bool,
) -> Result<(usize, usize), FwError> {
    let (member_name, data) = read_ar_member(deb_bytes, "data.tar.")?;
    if member_name.ends_with(".xz") {
        let dec = XzDecoder::new(Cursor::new(data));
        extract_tar_reader(dec, out_dir, strip_docs)
    } else if member_name.ends_with(".zst") {
        let dec = ZstdDecoder::new(Cursor::new(data))
            .map_err(|e| FwError::Harvest(format!("failed to open zstd decoder: {e}")))?;
        extract_tar_reader(dec, out_dir, strip_docs)
    } else if member_name.ends_with(".gz") {
        let dec = GzDecoder::new(Cursor::new(data));
        extract_tar_reader(dec, out_dir, strip_docs)
    } else if member_name == "data.tar" {
        extract_tar_reader(Cursor::new(data), out_dir, strip_docs)
    } else {
        Err(FwError::Harvest(format!(
            "unsupported data archive format '{member_name}'"
        )))
    }
}

fn sha256_file_hex(path: &Path) -> Result<String, FwError> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn curl_download(url: &str, dst: &Path) -> Result<(), FwError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dst.with_extension("part");
    let status = Command::new("curl")
        .args(["-fsSL", "--retry", "3", "--retry-delay", "1", "-o"])
        .arg(&tmp)
        .arg(url)
        .status()
        .map_err(|e| FwError::Harvest(format!("failed to spawn curl for '{url}': {e}")))?;
    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(FwError::Harvest(format!(
            "curl failed ({status}) downloading '{url}'"
        )));
    }
    fs::rename(&tmp, dst)?;
    Ok(())
}

fn ensure_dynamic_loader_symlink(out_dir: &Path, arch: &str) -> Result<(), FwError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let (link_rel, target_check_rel, link_target) = match arch {
            "arm64" => (
                "usr/lib/ld-linux-aarch64.so.1",
                "usr/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1",
                "aarch64-linux-gnu/ld-linux-aarch64.so.1",
            ),
            "armhf" => (
                "usr/lib/ld-linux-armhf.so.3",
                "usr/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3",
                "arm-linux-gnueabihf/ld-linux-armhf.so.3",
            ),
            "amd64" => (
                "usr/lib64/ld-linux-x86-64.so.2",
                "usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
                "../lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
            ),
            _ => return Ok(()),
        };
        let link_path = out_dir.join(link_rel);
        let target_path = out_dir.join(target_check_rel);
        if fs::symlink_metadata(&link_path).is_err() && target_path.exists() {
            if let Some(parent) = link_path.parent() {
                fs::create_dir_all(parent)?;
            }
            symlink(link_target, &link_path)?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (out_dir, arch);
    }
    Ok(())
}

fn generate_ca_bundle(out_dir: &Path) -> Result<usize, FwError> {
    let mozilla_dir = out_dir.join("usr/share/ca-certificates/mozilla");
    if !mozilla_dir.is_dir() {
        return Ok(0);
    }
    let mut crt_paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&mozilla_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("crt") && path.is_file() {
            crt_paths.push(path);
        }
    }
    if crt_paths.is_empty() {
        return Ok(0);
    }
    crt_paths.sort();

    let mut bundle = Vec::new();
    for path in &crt_paths {
        let pem = fs::read(path)?;
        bundle.extend_from_slice(&pem);
        if !pem.ends_with(b"\n") {
            bundle.push(b'\n');
        }
    }
    let dst = out_dir.join("etc/ssl/certs/ca-certificates.crt");
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&dst, bundle)?;
    Ok(crt_paths.len())
}

fn compile_glib_schemas(out_dir: &Path) -> Result<bool, FwError> {
    let schemas_dir = out_dir.join("usr/share/glib-2.0/schemas");
    if !schemas_dir.is_dir() {
        return Ok(false);
    }
    let mut has_xml = false;
    for entry in fs::read_dir(&schemas_dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) == Some("xml") {
            has_xml = true;
            break;
        }
    }
    if !has_xml {
        return Ok(false);
    }
    let status = Command::new("glib-compile-schemas")
        .arg(&schemas_dir)
        .status()
        .map_err(|e| {
            FwError::Harvest(format!(
                "failed to run glib-compile-schemas on '{}': {e}",
                schemas_dir.display()
            ))
        })?;
    if !status.success() {
        return Err(FwError::Harvest(format!(
            "glib-compile-schemas failed ({status}) on '{}'",
            schemas_dir.display()
        )));
    }
    let compiled = schemas_dir.join("gschemas.compiled");
    if !compiled.is_file() {
        return Err(FwError::Harvest(format!(
            "glib-compile-schemas did not produce '{}'",
            compiled.display()
        )));
    }
    Ok(true)
}

fn update_mime_db_best_effort(out_dir: &Path) {
    let mime_dir = out_dir.join("usr/share/mime");
    if !mime_dir.is_dir() {
        return;
    }
    match Command::new("update-mime-database").arg(&mime_dir).status() {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!(
                "warning: update-mime-database exited with {status} on '{}'",
                mime_dir.display()
            );
        }
        Err(_) => {
            // Host may not have shared-mime-info installed; skip silently.
        }
    }
}

fn install_busybox_symlinks(out_dir: &Path) -> Result<usize, FwError> {
    let bb_usr = out_dir.join("usr/bin/busybox");
    let bb_bin = out_dir.join("bin/busybox");
    if !bb_usr.exists() && !bb_bin.exists() {
        return Ok(0);
    }
    let target_dir = out_dir.join("usr/bin");
    fs::create_dir_all(&target_dir)?;
    let mut created = 0usize;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        for name in BUSYBOX_SYMLINKS {
            let link = target_dir.join(name);
            if fs::symlink_metadata(&link).is_err() {
                symlink("busybox", &link)?;
                created += 1;
            }
        }
    }
    Ok(created)
}

/// Downloads, caches, verifies, resolves, and extracts Debian packages for the
/// configured architecture and profile.
pub fn harvest_debian_packages(cfg: &HarvestConfig) -> Result<HarvestReport, FwError> {
    let multiarch = debian_multiarch(&cfg.arch)?;
    fs::create_dir_all(&cfg.out_dir)?;
    let arch_cache = cfg.cache_dir.join(&cfg.arch);
    let pool_cache = arch_cache.join("pool");
    fs::create_dir_all(&pool_cache)?;

    let packages_xz = arch_cache.join("Packages.xz");
    if !packages_xz.is_file() {
        let url = format!(
            "{}/dists/{}/main/binary-{}/Packages.xz",
            cfg.mirror.trim_end_matches('/'),
            cfg.suite,
            cfg.arch
        );
        curl_download(&url, &packages_xz)?;
    }

    let xz_bytes = fs::read(&packages_xz)?;
    let mut packages_text = String::new();
    XzDecoder::new(Cursor::new(xz_bytes))
        .read_to_string(&mut packages_text)
        .map_err(|e| FwError::Harvest(format!("failed to decompress Packages.xz: {e}")))?;
    let index = parse_packages_index(&packages_text);
    if index.is_empty() {
        return Err(FwError::Harvest(
            "parsed 0 packages from Packages.xz".to_string(),
        ));
    }

    let mut roots: Vec<String> = match cfg.profile {
        HarvestProfile::Headers => HEADERS_ROOT_PACKAGES.iter().map(|s| s.to_string()).collect(),
        HarvestProfile::Runtime => RUNTIME_ROOT_PACKAGES.iter().map(|s| s.to_string()).collect(),
    };
    roots.extend(cfg.extra_packages.iter().cloned());

    let excludes: HashSet<String> = cfg.excludes.iter().cloned().collect();
    let headers_only = cfg.profile == HarvestProfile::Headers;
    let resolved = resolve_packages(&index, &roots, &excludes, headers_only)?;

    ensure_usr_merge_layout(&cfg.out_dir, &cfg.arch)?;

    let mut downloaded = 0usize;
    let mut cached = 0usize;
    let mut files_extracted = 0usize;
    let mut symlinks_created = 0usize;

    for pkg in &resolved {
        let deb_name = Path::new(&pkg.filename)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| FwError::Harvest(format!("invalid deb filename '{}'", pkg.filename)))?;
        let deb_path = pool_cache.join(deb_name);

        let need_dl = if deb_path.is_file() && !pkg.sha256.is_empty() {
            sha256_file_hex(&deb_path)? != pkg.sha256
        } else {
            !deb_path.is_file()
        };

        if need_dl {
            let url = format!("{}/{}", cfg.mirror.trim_end_matches('/'), pkg.filename);
            curl_download(&url, &deb_path)?;
            if !pkg.sha256.is_empty() {
                let got = sha256_file_hex(&deb_path)?;
                if got != pkg.sha256 {
                    let _ = fs::remove_file(&deb_path);
                    return Err(FwError::Harvest(format!(
                        "SHA-256 mismatch for {}: expected {}, got {}",
                        pkg.package, pkg.sha256, got
                    )));
                }
            }
            downloaded += 1;
        } else {
            cached += 1;
        }

        let deb_bytes = fs::read(&deb_path)?;
        let (f_cnt, s_cnt) = extract_deb_bytes(&deb_bytes, &cfg.out_dir, cfg.strip_docs)?;
        files_extracted += f_cnt;
        symlinks_created += s_cnt;
    }

    let busybox_links = if cfg.profile == HarvestProfile::Runtime {
        ensure_usr_merge_layout(&cfg.out_dir, &cfg.arch)?;
        ensure_dynamic_loader_symlink(&cfg.out_dir, &cfg.arch)?;
        let _ = generate_ca_bundle(&cfg.out_dir)?;
        let _ = compile_glib_schemas(&cfg.out_dir)?;
        update_mime_db_best_effort(&cfg.out_dir);
        install_busybox_symlinks(&cfg.out_dir)?
    } else {
        0
    };

    let elf_audit = if cfg.audit_elf {
        Some(audit_rootfs_elf(&cfg.out_dir, &cfg.arch, Some(&index))?)
    } else {
        None
    };

    Ok(HarvestReport {
        arch: cfg.arch.clone(),
        multiarch: multiarch.to_string(),
        profile: cfg.profile,
        packages_selected: resolved.iter().map(|p| p.package.clone()).collect(),
        packages_downloaded: downloaded,
        packages_cached: cached,
        files_extracted,
        symlinks_created,
        busybox_links,
        elf_audit,
    })
}

// ---------------------------------------------------------------------------
// Pure-Rust ELF32/ELF64 DT_NEEDED audit
// ---------------------------------------------------------------------------

struct ElfDynamicInfo {
    needed: Vec<String>,
    runpaths: Vec<String>,
}

fn read_u16_e(buf: &[u8], off: usize, le: bool) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    })
}

fn read_u32_e(buf: &[u8], off: usize, le: bool) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    })
}

fn read_u64_e(buf: &[u8], off: usize, le: bool) -> Option<u64> {
    let b: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(if le {
        u64::from_le_bytes(b)
    } else {
        u64::from_be_bytes(b)
    })
}

fn vaddr_to_offset(loads: &[(u64, u64, u64)], vaddr: u64) -> Option<usize> {
    for &(seg_vaddr, seg_off, seg_filesz) in loads {
        if vaddr >= seg_vaddr && vaddr < seg_vaddr.saturating_add(seg_filesz) {
            return usize::try_from(seg_off + (vaddr - seg_vaddr)).ok();
        }
    }
    None
}

fn read_cstr_at(data: &[u8], base: usize, off: usize) -> Option<String> {
    let start = base.checked_add(off)?;
    let slice = data.get(start..)?;
    let end = slice.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn parse_elf_dynamic(data: &[u8]) -> Option<ElfDynamicInfo> {
    if data.len() < 52 || &data[0..4] != b"\x7fELF" {
        return None;
    }
    let class = data[4]; // 1 = ELF32, 2 = ELF64
    let le = match data[5] {
        1 => true,
        2 => false,
        _ => return None,
    };

    let mut loads: Vec<(u64, u64, u64)> = Vec::new();
    let mut dyn_range: Option<(usize, usize)> = None;
    let mut needed_offs: Vec<usize> = Vec::new();
    let mut runpath_offs: Vec<usize> = Vec::new();
    let mut rpath_offs: Vec<usize> = Vec::new();
    let mut strtab_vaddr: Option<u64> = None;

    if class == 2 {
        let phoff = read_u64_e(data, 32, le)? as usize;
        let phentsize = read_u16_e(data, 54, le)? as usize;
        let phnum = read_u16_e(data, 56, le)? as usize;
        if phentsize < 56 {
            return None;
        }
        for i in 0..phnum {
            let p = phoff.checked_add(i.checked_mul(phentsize)?)?;
            let p_type = read_u32_e(data, p, le)?;
            let p_offset = read_u64_e(data, p + 8, le)?;
            let p_vaddr = read_u64_e(data, p + 16, le)?;
            let p_filesz = read_u64_e(data, p + 32, le)?;
            if p_type == 1 {
                loads.push((p_vaddr, p_offset, p_filesz));
            } else if p_type == 2 {
                dyn_range = Some((p_offset as usize, p_filesz as usize));
            }
        }
        let (d_off, d_sz) = dyn_range?;
        let d_end = d_off.checked_add(d_sz)?.min(data.len());
        let mut pos = d_off;
        while pos + 16 <= d_end {
            let d_tag = read_u64_e(data, pos, le)? as i64;
            let d_val = read_u64_e(data, pos + 8, le)?;
            pos += 16;
            match d_tag {
                0 => break,
                1 => needed_offs.push(d_val as usize),
                5 => strtab_vaddr = Some(d_val),
                15 => rpath_offs.push(d_val as usize),
                29 => runpath_offs.push(d_val as usize),
                _ => {}
            }
        }
    } else if class == 1 {
        let phoff = read_u32_e(data, 28, le)? as usize;
        let phentsize = read_u16_e(data, 42, le)? as usize;
        let phnum = read_u16_e(data, 44, le)? as usize;
        if phentsize < 32 {
            return None;
        }
        for i in 0..phnum {
            let p = phoff.checked_add(i.checked_mul(phentsize)?)?;
            let p_type = read_u32_e(data, p, le)?;
            let p_offset = u64::from(read_u32_e(data, p + 4, le)?);
            let p_vaddr = u64::from(read_u32_e(data, p + 8, le)?);
            let p_filesz = u64::from(read_u32_e(data, p + 16, le)?);
            if p_type == 1 {
                loads.push((p_vaddr, p_offset, p_filesz));
            } else if p_type == 2 {
                dyn_range = Some((p_offset as usize, p_filesz as usize));
            }
        }
        let (d_off, d_sz) = dyn_range?;
        let d_end = d_off.checked_add(d_sz)?.min(data.len());
        let mut pos = d_off;
        while pos + 8 <= d_end {
            let d_tag = read_u32_e(data, pos, le)? as i32;
            let d_val = u64::from(read_u32_e(data, pos + 4, le)?);
            pos += 8;
            match d_tag {
                0 => break,
                1 => needed_offs.push(d_val as usize),
                5 => strtab_vaddr = Some(d_val),
                15 => rpath_offs.push(d_val as usize),
                29 => runpath_offs.push(d_val as usize),
                _ => {}
            }
        }
    } else {
        return None;
    }

    let strtab_off = vaddr_to_offset(&loads, strtab_vaddr?)?;
    let needed: Vec<String> = needed_offs
        .into_iter()
        .filter_map(|o| read_cstr_at(data, strtab_off, o))
        .collect();
    let path_offs = if !runpath_offs.is_empty() {
        runpath_offs
    } else {
        rpath_offs
    };
    let mut runpaths = Vec::new();
    for o in path_offs {
        if let Some(s) = read_cstr_at(data, strtab_off, o) {
            for part in s.split(':') {
                if !part.is_empty() {
                    runpaths.push(part.to_string());
                }
            }
        }
    }
    Some(ElfDynamicInfo { needed, runpaths })
}

fn resolve_host_path_in_rootfs(rootfs: &Path, start: &Path) -> Option<PathBuf> {
    let mut cur = start.to_path_buf();
    for _ in 0..16 {
        let meta = fs::symlink_metadata(&cur).ok()?;
        if !meta.file_type().is_symlink() {
            return meta.file_type().is_file().then_some(cur);
        }
        let target = fs::read_link(&cur).ok()?;
        cur = if target.is_absolute() {
            rootfs.join(target.strip_prefix("/").ok()?)
        } else {
            cur.parent()?.join(target)
        };
    }
    None
}

fn find_in_search_dirs(rootfs: &Path, search_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    for dir in search_dirs {
        let candidate = dir.join(name);
        if let Some(resolved) = resolve_host_path_in_rootfs(rootfs, &candidate) {
            return Some(resolved);
        }
    }
    None
}

fn suggest_packages_for_soname(index: Option<&[DebPackage]>, soname: &str) -> Vec<String> {
    let Some(pkgs) = index else {
        return Vec::new();
    };
    let stem = soname
        .split(".so")
        .next()
        .unwrap_or(soname)
        .to_ascii_lowercase();
    if stem.len() < 4 {
        return Vec::new();
    }
    let mut matches: Vec<String> = pkgs
        .iter()
        .map(|p| &p.package)
        .filter(|name| name.to_ascii_lowercase().starts_with(&stem))
        .take(3)
        .cloned()
        .collect();
    matches.sort();
    matches.dedup();
    matches
}

/// Audits WPE WebKit and `wpa_supplicant` ELF binaries/libraries inside `rootfs`
/// recursively checking every `DT_NEEDED` shared library.
pub fn audit_rootfs_elf(
    rootfs: &Path,
    arch: &str,
    index: Option<&[DebPackage]>,
) -> Result<ElfAuditReport, FwError> {
    let multiarch = debian_multiarch(arch)?;
    let default_search: Vec<PathBuf> = vec![
        rootfs.join("usr/lib").join(multiarch),
        rootfs.join("usr/lib"),
        rootfs.join("lib").join(multiarch),
        rootfs.join("lib"),
        rootfs.join("usr/lib").join(multiarch).join("wpe-webkit-2.0"),
        rootfs.join("usr/lib").join(multiarch).join("gstreamer-1.0"),
    ];
    let seed_dirs: Vec<PathBuf> = vec![
        rootfs.join("usr/lib").join(multiarch),
        rootfs.join("usr/lib").join(multiarch).join("wpe-webkit-2.0"),
        rootfs.join("usr/libexec/wpe-webkit-2.0"),
        rootfs.join("usr/sbin"),
        rootfs.join("usr/bin"),
        rootfs.join("sbin"),
        rootfs.join("bin"),
    ];

    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    for seed in ELF_AUDIT_SEEDS {
        if let Some(path) = find_in_search_dirs(rootfs, &seed_dirs, seed) {
            if visited.insert(path.clone()) {
                queue.push_back(path);
            }
        }
    }

    let mut checked = Vec::new();
    let mut missing = Vec::new();
    let mut missing_seen: HashSet<(String, String)> = HashSet::new();

    while let Some(bin_path) = queue.pop_front() {
        let rel = bin_path
            .strip_prefix(rootfs)
            .unwrap_or(&bin_path)
            .to_string_lossy()
            .replace('\\', "/");
        checked.push(rel.clone());

        let data = match fs::read(&bin_path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let Some(dyn_info) = parse_elf_dynamic(&data) else {
            continue;
        };

        let origin_rel = bin_path
            .parent()
            .and_then(|p| p.strip_prefix(rootfs).ok())
            .map(|p| format!("/{}", p.to_string_lossy().replace('\\', "/")))
            .unwrap_or_else(|| "/".to_string());

        let mut search = Vec::with_capacity(dyn_info.runpaths.len() + default_search.len());
        for rp in &dyn_info.runpaths {
            let expanded = rp.replace("$ORIGIN", &origin_rel);
            let stripped = expanded.trim_start_matches('/');
            search.push(rootfs.join(stripped));
        }
        search.extend(default_search.iter().cloned());

        for soname in dyn_info.needed {
            if let Some(found) = find_in_search_dirs(rootfs, &search, &soname) {
                if visited.insert(found.clone()) {
                    queue.push_back(found);
                }
            } else if missing_seen.insert((rel.clone(), soname.clone())) {
                missing.push(MissingSoname {
                    needed_by: rel.clone(),
                    suggested_packages: suggest_packages_for_soname(index, &soname),
                    soname,
                });
            }
        }
    }

    checked.sort();
    Ok(ElfAuditReport { checked, missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_packages_and_deps() {
        let idx_text = "\
Package: libfoo1
Version: 1.2-3
Architecture: arm64
Depends: libc6 (>= 2.34), libbar1 | libbaz1, python3:any
Pre-Depends: dpkg (>= 1.19)
Provides: libfoo-virtual (= 1.2)
Filename: pool/main/f/foo/libfoo1_1.2-3_arm64.deb
Size: 1234
SHA256: abcd

Package: libbar1
Version: 1.0
Architecture: arm64
Filename: pool/main/b/bar/libbar1_1.0_arm64.deb
Size: 567
SHA256: ef01
";
        let pkgs = parse_packages_index(idx_text);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].package, "libfoo1");
        let deps = parse_dep_list(&pkgs[0].depends);
        assert_eq!(
            deps,
            vec![
                vec!["libc6".to_string()],
                vec!["libbar1".to_string(), "libbaz1".to_string()],
                vec!["python3".to_string()],
            ]
        );

        let excludes = HashSet::new();
        let resolved =
            resolve_packages(&pkgs, &["libfoo-virtual".to_string()], &excludes, false).unwrap();
        let names: Vec<&str> = resolved.iter().map(|p| p.package.as_str()).collect();
        assert_eq!(names, vec!["libbar1", "libfoo1"]);
    }

    #[test]
    fn ar_archive_reader_handles_odd_padding() {
        let mut ar = Vec::new();
        ar.extend_from_slice(b"!<arch>\n");
        let write_member = |ar: &mut Vec<u8>, name: &str, payload: &[u8]| {
            let hdr = format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                "0",
                "0",
                "0",
                "100644",
                payload.len()
            );
            ar.extend_from_slice(hdr.as_bytes());
            ar.extend_from_slice(payload);
            if !payload.len().is_multiple_of(2) {
                ar.push(b'\n');
            }
        };
        write_member(&mut ar, "debian-binary", b"2.0\n");
        write_member(&mut ar, "control.tar.xz", b"123"); // odd size -> padded
        write_member(&mut ar, "data.tar.zst", b"DATA_PAYLOAD");

        let (name, payload) = read_ar_member(&ar, "data.tar.").unwrap();
        assert_eq!(name, "data.tar.zst");
        assert_eq!(payload, b"DATA_PAYLOAD");
    }

    #[test]
    fn usr_merge_path_normalization() {
        let dir = std::env::temp_dir().join(format!("redfin-usrmerge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/lib")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("usr/lib", dir.join("lib")).unwrap();
            let norm =
                normalize_usr_merge_path(&dir, Path::new("./lib/aarch64-linux-gnu/libtest.so"))
                    .unwrap()
                    .unwrap();
            assert_eq!(norm, PathBuf::from("usr/lib/aarch64-linux-gnu/libtest.so"));
        }
        assert!(normalize_usr_merge_path(&dir, Path::new("../evil")).is_err());
        assert_eq!(normalize_usr_merge_path(&dir, Path::new(".")).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
