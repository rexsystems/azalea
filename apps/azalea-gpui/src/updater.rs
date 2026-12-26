//! lib/updater.ts plus the parts of tauri-plugin-updater the Tauri build
//! used. `latest.json` comes from the same endpoints, the package for this
//! install type is picked the same way (`{os}-{arch}-{installer}`, then
//! `{os}-{arch}`), its minisign signature is checked against the same public
//! key, and it is installed the way the plugin installed it.
//!
//! The release workflow packages this binary with Tauri's bundler, which
//! patches `__TAURI_BUNDLE_TYPE` in each package so the app knows whether it
//! was installed from a deb, rpm, AppImage, NSIS or MSI package.

use std::path::Path;
#[cfg(not(target_os = "windows"))]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const ENDPOINTS: &[&str] = &[
    "https://updates.azalea.rexsystems.me/latest.json",
    "https://azalea.rexsystems.me/updates/latest.json",
    "https://github.com/rexsystems/azalea/releases/latest/download/latest.json",
];

/// Written by every release, stable ones included.
const NIGHTLY_ENDPOINT: &str = "https://updates.azalea.rexsystems.me/nightly.json";

const CHANNEL_KEY: &str = "azalea-update-channel";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Nightly => "nightly",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "nightly" => Channel::Nightly,
            _ => Channel::Stable,
        }
    }
}

pub fn channel() -> Channel {
    Channel::parse(crate::kv::get(CHANNEL_KEY).as_deref().unwrap_or_default())
}

pub fn set_channel(channel: Channel) {
    crate::kv::set(CHANNEL_KEY, channel.as_str());
}

/// Where to look, in order. Nightly falls back to the stable manifests.
fn endpoints(channel: Channel) -> Vec<&'static str> {
    if let Some(url) = test_manifest() {
        return vec![url];
    }
    let nightly = (channel == Channel::Nightly).then_some(NIGHTLY_ENDPOINT);
    nightly
        .into_iter()
        .chain(ENDPOINTS.iter().copied())
        .collect()
}

/// plugins.updater.pubkey in tauri.conf.json.
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDM0Rjg1ODJDOUYxOTYyQUEKUldTcVlobWZMRmo0TkpJSzZPeG96bVp6QVYzbk0vcXFWbWRIOW5hV2lMem93NmRWMVVkenlYZ20K";

// The bundler looks for this exact string and rewrites it per package type
// (tauri_utils::platform). `mut` and `#[used]` keep it in the binary.
#[used]
static mut __TAURI_BUNDLE_TYPE: &str = "__TAURI_BUNDLE_TYPE_VAR_UNK";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleType {
    Deb,
    Rpm,
    AppImage,
    Msi,
    Nsis,
    App,
}

/// tauri_utils::platform::bundle_type
pub fn bundle_type() -> Option<BundleType> {
    // A volatile read so the compiler can't fold the unpatched value into
    // the comparison.
    let value: &str = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(__TAURI_BUNDLE_TYPE)) };
    match value {
        "__TAURI_BUNDLE_TYPE_VAR_DEB" => Some(BundleType::Deb),
        "__TAURI_BUNDLE_TYPE_VAR_RPM" => Some(BundleType::Rpm),
        "__TAURI_BUNDLE_TYPE_VAR_APP" => Some(BundleType::AppImage),
        "__TAURI_BUNDLE_TYPE_VAR_MSI" => Some(BundleType::Msi),
        "__TAURI_BUNDLE_TYPE_VAR_NSS" => Some(BundleType::Nsis),
        _ if cfg!(target_os = "macos") => Some(BundleType::App),
        _ => None,
    }
}

impl BundleType {
    fn installer(self) -> &'static str {
        match self {
            BundleType::Deb => "deb",
            BundleType::Rpm => "rpm",
            BundleType::AppImage => "appimage",
            BundleType::Msi => "msi",
            BundleType::Nsis => "nsis",
            BundleType::App => "app",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PendingUpdate {
    pub version: String,
    url: String,
    signature: String,
}

pub enum UpdateCheck {
    Current,
    Available(PendingUpdate),
    Unavailable { message: String },
}

/// Debug builds look for updates only when this names a manifest, to try the
/// update screens. Release builds never read it.
#[cfg(debug_assertions)]
fn test_manifest() -> Option<&'static str> {
    static URL: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    URL.get_or_init(|| std::env::var("AZALEA_TEST_UPDATE_MANIFEST").ok())
        .as_deref()
}

#[cfg(not(debug_assertions))]
fn test_manifest() -> Option<&'static str> {
    None
}

/// isUpdaterSupported: release builds only.
pub fn supported() -> bool {
    !cfg!(debug_assertions) || test_manifest().is_some()
}

/// The page with a version's notes and packages: `0.3.1+9` is the release
/// `v0.3.1-build.9`.
pub fn release_url(version: &str) -> String {
    format!(
        "https://github.com/rexsystems/azalea/releases/tag/v{}",
        version.replacen('+', "-build.", 1)
    )
}

/// How much of a package has arrived; the total is 0 until it is known.
#[derive(Debug, Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    pub fn get(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

fn platform_key() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// formatUpdateError
pub fn format_error(message: &str) -> String {
    let lower = message.to_lowercase();
    if message.contains("valid release JSON")
        || message.contains("404")
        || message.contains("Not Found")
    {
        return "No published release yet. Updates appear after the first signed release is uploaded.".into();
    }
    if message.contains("network") || message.contains("fetch") {
        return "Could not reach the update server. Check your internet connection and try again."
            .into();
    }
    if lower.contains("unexpected os")
        || lower.contains("unsupported os")
        || lower.contains("unknown os")
    {
        return "Auto-updates are not available on this platform.".into();
    }
    if message.contains("fallback platforms")
        || message.contains("were found in the response")
        || message.contains("was not found in the response")
    {
        return "No update package for this install type yet. Try again after the next release, or download from azalea.rexsystems.me.".into();
    }
    message.trim_start_matches("Error: ").to_string()
}

pub const NETWORK_ERROR: &str = "network request failed";

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("azalea/{}", crate::APP_VERSION))
        .build()
        .map_err(|e| e.to_string())
}

async fn fetch_release() -> Result<serde_json::Value, String> {
    let client = client()?;
    let mut last = String::from("Could not fetch a valid release JSON from the remote");
    for url in endpoints(channel()) {
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<serde_json::Value>().await {
                    Ok(json) => return Ok(json),
                    Err(_) => last = "Could not fetch a valid release JSON from the remote".into(),
                }
            }
            Ok(resp) => {
                last = format!(
                    "Could not fetch a valid release JSON from the remote ({})",
                    resp.status()
                )
            }
            Err(_) => last = NETWORK_ERROR.into(),
        }
    }
    Err(last)
}

/// The Tauri app's version_comparator: release builds are stamped
/// `<base>+<build>`, and the build number decides between two of the same base.
fn is_newer(remote: &str, local: &str) -> bool {
    match (
        semver::Version::parse(remote),
        semver::Version::parse(local),
    ) {
        (Ok(remote), Ok(local)) => azalea_core::version_with_build_is_newer(&local, &remote),
        _ => false,
    }
}

/// The entry of `platforms` for this install, as the plugin picks it.
fn pick_platform(
    platforms: &serde_json::Map<String, serde_json::Value>,
    bundle: Option<BundleType>,
) -> Option<&serde_json::Value> {
    let key = platform_key();
    bundle
        .and_then(|b| platforms.get(&format!("{key}-{}", b.installer())))
        .or_else(|| platforms.get(&key))
}

/// checkForUpdate
pub async fn check() -> UpdateCheck {
    if !supported() {
        return UpdateCheck::Unavailable {
            message: "Auto-updates work in release builds only, not in dev mode.".into(),
        };
    }
    let release = match fetch_release().await {
        Ok(r) => r,
        Err(err) => {
            return UpdateCheck::Unavailable {
                message: format_error(&err),
            }
        }
    };
    let Some(version) = release.get("version").and_then(|v| v.as_str()) else {
        return UpdateCheck::Unavailable {
            message: format_error("Could not fetch a valid release JSON from the remote"),
        };
    };
    let version = version.trim_start_matches('v').to_string();
    if !is_newer(&version, crate::APP_VERSION) {
        return UpdateCheck::Current;
    }
    let not_found = || UpdateCheck::Unavailable {
        message: format_error(&format!(
            "the platform `{}` was not found in the response `platforms` object",
            platform_key()
        )),
    };
    let Some(platforms) = release.get("platforms").and_then(|p| p.as_object()) else {
        return not_found();
    };
    let Some(entry) = pick_platform(platforms, bundle_type()) else {
        return not_found();
    };
    let field = |name: &str| entry.get(name).and_then(|v| v.as_str()).map(str::to_string);
    match (field("url"), field("signature")) {
        (Some(url), Some(signature)) => UpdateCheck::Available(PendingUpdate {
            version,
            url,
            signature,
        }),
        _ => not_found(),
    }
}

fn base64_to_string(value: &str) -> Result<String, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|e| format!("Invalid signature encoding: {e}"))?;
    String::from_utf8(bytes).map_err(|_| "Invalid signature encoding".to_string())
}

/// verify_signature: the minisign signature, then the version it was signed for.
fn verify(bytes: &[u8], signature: &str, version: &str) -> Result<(), String> {
    let public_key = minisign_verify::PublicKey::decode(&base64_to_string(PUBKEY)?)
        .map_err(|e| format!("Invalid updater public key: {e}"))?;
    let signature = minisign_verify::Signature::decode(&base64_to_string(signature)?)
        .map_err(|e| format!("Invalid update signature: {e}"))?;
    public_key
        .verify(bytes, &signature, true)
        .map_err(|e| format!("The update's signature is not valid: {e}"))?;
    let signed = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"));
    if let Some(signed) = signed {
        let same = match (
            semver::Version::parse(signed.trim_start_matches('v')),
            semver::Version::parse(version),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => signed == version,
        };
        if !same {
            return Err(format!(
                "The update was signed for version {signed}, not {version}."
            ));
        }
    }
    Ok(())
}

async fn download(update: &PendingUpdate, progress: &Progress) -> Result<Vec<u8>, String> {
    let mut resp = client()?
        .get(&update.url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|_| NETWORK_ERROR.to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "Download request failed with status: {}",
            resp.status()
        ));
    }
    let total = resp.content_length().unwrap_or(0);
    progress.total.store(total, Ordering::Relaxed);
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| NETWORK_ERROR.to_string())? {
        bytes.extend_from_slice(&chunk);
        progress.done.store(bytes.len() as u64, Ordering::Relaxed);
    }
    Ok(bytes)
}

/// Downloads the update and installs it (on Windows: starts its installer).
/// The new version runs after [`relaunch`].
pub async fn download_and_install(
    update: PendingUpdate,
    progress: Arc<Progress>,
) -> Result<(), String> {
    let bytes = download(&update, &progress).await?;
    verify(&bytes, &update.signature, &update.version)?;
    install(&bytes, &update.version)
}

/// `azalea --install-update <package> <signature file> <version>`: the
/// in-app install, minus the window and the restart. The release workflow
/// runs it on the previous release in a Fedora container, so a build whose
/// package the updater can't install is never published.
pub fn install_from_command_line(args: &[String]) -> Result<(), String> {
    let [package, signature, version] = args else {
        return Err("usage: azalea --install-update <package> <signature file> <version>".into());
    };
    let bytes = std::fs::read(package).map_err(|e| format!("{package}: {e}"))?;
    let signature = std::fs::read_to_string(signature).map_err(|e| format!("{signature}: {e}"))?;
    verify(&bytes, &signature, version)?;
    install(&bytes, version)
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn temp_dir_in(dir: &Path, version: &str) -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new()
        .prefix(&format!("Azalea-{version}-updater-"))
        .tempdir_in(dir)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- Windows

#[cfg(target_os = "windows")]
fn install(bytes: &[u8], version: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let is_exe = bytes.starts_with(b"MZ");
    let is_msi = bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    if !is_exe && !is_msi {
        return Err("The update is not an installer this app can run.".into());
    }
    // Kept (not deleted on drop): the installer still runs after we exit.
    let dir = temp_dir_in(&std::env::temp_dir(), version)?.keep();
    let path = dir.join(if is_exe {
        format!("Azalea-{version}-installer.exe")
    } else {
        format!("Azalea-{version}-installer.msi")
    });
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;

    // Passive install that restarts the app afterwards, as the plugin's
    // default WindowsUpdateInstallMode::Passive.
    let (file, params): (std::ffi::OsString, String) = if is_exe {
        (path.into_os_string(), "/P /UPDATE /R /ARGS".into())
    } else {
        let msiexec = std::env::var("SYSTEMROOT")
            .map(|root| format!("{root}\\System32\\msiexec.exe"))
            .unwrap_or_else(|_| "msiexec.exe".into());
        (
            msiexec.into(),
            format!(
                "/i \"{}\" /passive /promptrestart AUTOLAUNCHAPP=True LAUNCHAPPARGS=\"\"",
                path.display()
            ),
        )
    };
    let verb = wide(std::ffi::OsStr::new("open"));
    let file = wide(&file);
    let params = wide(std::ffi::OsStr::new(&params));
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOW,
        )
    };
    if result as isize <= 32 {
        return Err(format!(
            "Could not start the installer (error {}).",
            result as isize
        ));
    }
    Ok(())
}

/// Leaves the stage to the new version; returns only when that failed.
#[cfg(target_os = "windows")]
pub fn relaunch() -> Result<(), String> {
    // The installer waits for the app to close and starts it again.
    std::process::exit(0);
}

// ------------------------------------------------------------------ Linux

/// Whether this copy updates itself, or a package manager does it.
#[cfg(target_os = "linux")]
pub fn can_install() -> bool {
    // The AUR package holds the same binary as the .deb.
    bundle_type() != Some(BundleType::Deb)
        || first_existing(&["/usr/bin/dpkg", "/bin/dpkg"]).is_some()
}

/// Whether this copy updates itself, or a package manager does it.
#[cfg(not(target_os = "linux"))]
pub fn can_install() -> bool {
    true
}

#[cfg(target_os = "linux")]
fn install(bytes: &[u8], version: &str) -> Result<(), String> {
    if !can_install() {
        return Err("Azalea was installed by your package manager. Update it there.".into());
    }
    match bundle_type() {
        Some(BundleType::Deb) => install_package(bytes, version, "deb"),
        Some(BundleType::Rpm) => install_package(bytes, version, "rpm"),
        _ => install_appimage(bytes, version),
    }
}

/// The first of `paths` that exists.
#[cfg(target_os = "linux")]
fn first_existing(paths: &[&'static str]) -> Option<&'static str> {
    paths
        .iter()
        .copied()
        .find(|p| std::path::Path::new(p).exists())
}

/// How to install a downloaded package. apt and dnf pull in any new
/// dependency the release added; plain dpkg -i / rpm -U would refuse the
/// package (and dpkg leaves it half-configured). Paths are absolute so
/// pkexec's cleaned-up environment can't pick something else.
#[cfg(target_os = "linux")]
fn package_command(ext: &str, pkg: &std::path::Path) -> (String, Vec<String>) {
    let pkg = pkg.to_string_lossy().to_string();
    let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if ext == "deb" {
        if let Some(apt) = first_existing(&["/usr/bin/apt-get", "/bin/apt-get"]) {
            let mut args = own(&[
                "install",
                "-y",
                "--allow-downgrades",
                // Wait for unattended-upgrades instead of failing on the lock.
                "-o",
                "DPkg::Lock::Timeout=120",
            ]);
            args.push(pkg);
            return (apt.into(), args);
        }
        let dpkg = first_existing(&["/usr/bin/dpkg", "/bin/dpkg"]).unwrap_or("dpkg");
        return (dpkg.into(), vec!["-i".into(), pkg]);
    }
    // The release RPMs carry no GPG signature, which rpm 6 refuses, and dnf
    // too where localpkg_gpgcheck is on. download_and_install has already
    // checked minisign.
    if let Some(dnf) = first_existing(&["/usr/bin/dnf5", "/usr/bin/dnf"]) {
        let mut args = own(&[
            "install",
            "-y",
            // Only our package skips the GPG check; --nogpgcheck would also
            // skip it for dependencies pulled from the distribution's repos.
            "--setopt=localpkg_gpgcheck=False",
            // dnf5 on Fedora aborts when any repo can't be reached, so one
            // dead third-party repo would block an update that needs none.
            "--setopt=skip_if_unavailable=True",
        ]);
        args.push(pkg);
        return (dnf.into(), args);
    }
    if let Some(zypper) = first_existing(&["/usr/bin/zypper"]) {
        let mut args = own(&["--non-interactive", "install", "--allow-unsigned-rpm"]);
        args.push(pkg);
        return (zypper.into(), args);
    }
    let rpm = first_existing(&["/usr/bin/rpm", "/bin/rpm"]).unwrap_or("rpm");
    (rpm.into(), vec!["-U".into(), "--nosignature".into(), pkg])
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
enum Elevated {
    Done,
    Cancelled,
    /// pkexec can't ask here (no polkit agent, no pkexec): try sudo.
    Unavailable,
    Failed(String),
}

/// Runs the install through pkexec, telling a refused or wrong password
/// apart from "pkexec can't ask on this desktop".
#[cfg(target_os = "linux")]
fn run_pkexec(program: &str, args: &[String]) -> Elevated {
    let Some(pkexec) = first_existing(&["/usr/bin/pkexec", "/bin/pkexec"]) else {
        return Elevated::Unavailable;
    };
    let Ok(out) = std::process::Command::new(pkexec)
        .arg(program)
        .args(args)
        .output()
    else {
        return Elevated::Unavailable;
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    match out.status.code() {
        Some(0) => Elevated::Done,
        Some(126) => Elevated::Cancelled,
        Some(127) => classify_127(&stderr),
        _ => Elevated::Failed(install_error_with_stdout(&out.stderr, &out.stdout)),
    }
}

/// pkexec's 127 means both "couldn't ask" and "asked, and the answer was
/// no". Only the first deserves a second password prompt.
#[cfg(target_os = "linux")]
fn classify_127(stderr: &str) -> Elevated {
    {
        {
            let lower = stderr.to_lowercase();
            // pkexec never got to ask: no agent, polkit down, or it refused
            // to run from here at all. Only then is a second prompt fair.
            let cannot_ask = [
                "no authentication agent",
                "error getting authority",
                "dead parents",
                "/etc/shells",
                "cannot run program",
                "not a setuid",
                "must be setuid root",
            ]
            .iter()
            .any(|m| lower.contains(m));
            if cannot_ask {
                Elevated::Unavailable
            } else if lower.contains("not authorized") {
                Elevated::Failed(
                    "The password wasn't accepted, or this account isn't allowed to install software."
                        .into(),
                )
            } else {
                Elevated::Failed(install_error(stderr.as_bytes()))
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn install_package(bytes: &[u8], version: &str, ext: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    let tmp = temp_dir_in(&std::env::temp_dir(), version)?;
    // apt's download user (_apt) reads the file too; a private temp dir
    // only earns a warning, but keep it readable all the same.
    let _ = std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755));
    let pkg = tmp.path().join(format!("azalea-{version}.{ext}"));
    std::fs::write(&pkg, bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::set_permissions(&pkg, std::fs::Permissions::from_mode(0o644));
    let (program, args) = package_command(ext, &pkg);

    // Already root (a root session, the release check's container): there
    // is no password to ask for.
    if unsafe { libc::geteuid() } == 0 {
        let out = Command::new(&program)
            .args(&args)
            .output()
            .map_err(|e| format!("Couldn't start {program}: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        return Err(install_error_with_stdout(&out.stderr, &out.stdout));
    }

    match run_pkexec(&program, &args) {
        Elevated::Done => return Ok(()),
        Elevated::Cancelled => return Err("The update was cancelled.".into()),
        Elevated::Failed(msg) => return Err(msg),
        Elevated::Unavailable => {}
    }

    // No polkit agent on this desktop: ask for the password ourselves, once.
    let password = [
        (
            "zenity",
            vec![
                "--password",
                "--title=Authentication Required",
                "--text=Enter your password to install the Azalea update:",
            ],
        ),
        (
            "kdialog",
            vec![
                "--password",
                "Enter your password to install the Azalea update:",
            ],
        ),
    ]
    .into_iter()
    .find_map(|(prog, args)| {
        let out = Command::new(prog).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    });
    let Some(password) = password else {
        return Err(
            "Couldn't ask for your password (no polkit agent, zenity or kdialog). Install the update from the website instead."
                .into(),
        );
    };
    use std::io::Write;
    let mut child = Command::new("sudo")
        // -k: don't lean on a cached sudo ticket from elsewhere; -p '': no
        // prompt text mixed into the error output.
        .args(["-S", "-k", "-p", ""])
        .arg(&program)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start sudo: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "{password}");
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
    if stderr.contains("incorrect password") || stderr.contains("try again") {
        return Err("The password wasn't accepted.".into());
    }
    if stderr.contains("not in the sudoers") || stderr.contains("not allowed") {
        return Err("This account isn't allowed to install software (not in sudoers).".into());
    }
    Err(install_error_with_stdout(&out.stderr, &out.stdout))
}

#[cfg(target_os = "linux")]
fn appimage_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from)
}

#[cfg(target_os = "linux")]
fn install_appimage(bytes: &[u8], version: &str) -> Result<(), String> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    let Some(target) = appimage_path() else {
        return Err(format_error(
            "the platform was not found in the response `platforms` object",
        ));
    };
    let is_gz = bytes.starts_with(&[0x1F, 0x8B]);
    let is_elf = bytes.starts_with(b"\x7FELF");
    if !is_gz && !is_elf {
        return Err("The update is neither an AppImage nor a compressed AppImage.".into());
    }
    let image: Vec<u8> = if is_gz {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        let mut found = None;
        for entry in archive.entries().map_err(|e| e.to_string())? {
            let mut entry = entry.map_err(|e| e.to_string())?;
            let is_appimage = entry
                .path()
                .ok()
                .and_then(|p| p.extension().map(|e| e == "AppImage"))
                .unwrap_or(false);
            if is_appimage {
                let mut buf = Vec::new();
                entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                found = Some(buf);
                break;
            }
        }
        found.ok_or("The update archive has no AppImage in it.")?
    } else {
        bytes.to_vec()
    };
    // Write next to the AppImage and rename over it: one swap on the same
    // file system, and the running copy keeps its open file.
    let dir = target.parent().ok_or("The AppImage has no folder")?;
    let tmp = temp_dir_in(dir, version)?;
    let staged = tmp.path().join("Azalea.AppImage");
    std::fs::write(&staged, &image).map_err(|e| e.to_string())?;
    let mode = std::fs::metadata(&target)
        .map(|m| m.permissions().mode())
        .unwrap_or(0o755);
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode | 0o111))
        .map_err(|e| e.to_string())?;
    std::fs::rename(&staged, &target).map_err(|e| e.to_string())
}

/// Like [`install_error`], but apt and dnf put some reasons on stdout.
#[cfg(target_os = "linux")]
fn install_error_with_stdout(stderr: &[u8], stdout: &[u8]) -> String {
    let has_text = String::from_utf8_lossy(stderr)
        .lines()
        .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with("W:"));
    if has_text {
        install_error(stderr)
    } else {
        install_error(stdout)
    }
}

/// The package manager's last line, which names the reason it refused.
#[cfg(target_os = "linux")]
fn install_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    match text.lines().map(str::trim).rfind(|line| !line.is_empty()) {
        Some(line) => format!("Failed to install the update: {line}"),
        None => "Failed to install the update package.".into(),
    }
}

/// Leaves the stage to the new version; returns only when that failed.
#[cfg(target_os = "linux")]
pub fn relaunch() -> Result<(), String> {
    let exe = appimage_path()
        .or_else(|| std::env::current_exe().ok())
        .ok_or("Could not find the app to restart")?;
    // The path of a replaced binary ends in " (deleted)".
    let exe = PathBuf::from(
        exe.to_string_lossy()
            .trim_end_matches(" (deleted)")
            .to_string(),
    );
    std::process::Command::new(exe)
        // Tells the new copy to wait for this one to finish exiting.
        .env(crate::app::single_instance::RELAUNCH_ENV, "1")
        .spawn()
        .map_err(|e| e.to_string())?;
    // Not `std::process::exit`: the NVIDIA driver crashes in its exit handler
    // while this window's GPU device is still open (see `exit_process`).
    crate::exit_process(0);
}

// ------------------------------------------------------------------ macOS

#[cfg(target_os = "macos")]
fn app_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| "Auto-updates only work for the installed Azalea.app.".to_string())
}

#[cfg(target_os = "macos")]
fn install(bytes: &[u8], version: &str) -> Result<(), String> {
    use std::process::Command;

    let bundle = app_bundle()?;
    let tmp = tempfile::Builder::new()
        .prefix(&format!("Azalea-{version}-updater-"))
        .tempdir()
        .map_err(|e| e.to_string())?;
    tar::Archive::new(flate2::read::GzDecoder::new(bytes))
        .unpack(tmp.path())
        .map_err(|e| format!("Could not unpack the update: {e}"))?;
    let new_app = std::fs::read_dir(tmp.path())
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("The update has no app in it.")?;

    // Move the running app aside, copy the new one in, and put the old one
    // back if that fails.
    let backup = tmp.path().join("previous.app");
    let moved = Command::new("mv")
        .arg(&bundle)
        .arg(&backup)
        .status()
        .is_ok_and(|s| s.success());
    if moved {
        if Command::new("ditto")
            .arg(&new_app)
            .arg(&bundle)
            .status()
            .is_ok_and(|s| s.success())
        {
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&bundle);
        let _ = Command::new("mv").arg(&backup).arg(&bundle).status();
    }

    // The Applications folder needs an administrator: ask the way the
    // plugin did.
    let quote = |p: &Path| p.display().to_string().replace('\'', "'\\''");
    let script = format!(
        "do shell script \"rm -rf '{0}' && ditto '{1}' '{0}'\" with administrator privileges",
        quote(&bundle),
        quote(&new_app)
    );
    if Command::new("osascript")
        .arg("-e")
        .arg(script)
        .status()
        .is_ok_and(|s| s.success())
    {
        Ok(())
    } else {
        Err("Failed to install the update.".into())
    }
}

/// Leaves the stage to the new version; returns only when that failed.
#[cfg(target_os = "macos")]
pub fn relaunch() -> Result<(), String> {
    let bundle = app_bundle()?;
    std::process::Command::new("open")
        .arg("-n")
        .arg(&bundle)
        .spawn()
        .map_err(|e| e.to_string())?;
    std::process::exit(0);
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn install(_bytes: &[u8], _version: &str) -> Result<(), String> {
    Err(format_error("unsupported OS"))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub fn relaunch() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_page() {
        assert_eq!(
            release_url("0.3.1+9"),
            "https://github.com/rexsystems/azalea/releases/tag/v0.3.1-build.9"
        );
    }

    #[test]
    fn build_number_decides_between_stamped_releases() {
        assert!(is_newer("0.2.2+8", "0.2.2+7"));
        assert!(!is_newer("0.2.2+7", "0.2.2+7"));
        assert!(!is_newer("0.2.2+6", "0.2.2+7"));
        assert!(is_newer("0.2.3+1", "0.2.2+9"));
        assert!(is_newer("0.2.2+1", "0.2.2"));
    }

    #[test]
    fn nightly_looks_at_its_own_manifest_first() {
        assert_eq!(endpoints(Channel::Stable), ENDPOINTS);
        let nightly = endpoints(Channel::Nightly);
        assert_eq!(nightly[0], NIGHTLY_ENDPOINT);
        assert_eq!(&nightly[1..], ENDPOINTS);
        assert_eq!(Channel::parse("nightly"), Channel::Nightly);
        assert_eq!(Channel::parse(""), Channel::Stable);
    }

    #[test]
    fn picks_the_install_type_first() {
        let platforms: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&format!(
            r#"{{"{k}": {{"url": "plain"}}, "{k}-deb": {{"url": "deb"}}}}"#,
            k = platform_key()
        ))
        .unwrap();
        let url = |b| pick_platform(&platforms, b).and_then(|v| v.get("url")?.as_str());
        assert_eq!(url(Some(BundleType::Deb)), Some("deb"));
        assert_eq!(url(Some(BundleType::Rpm)), Some("plain"));
        assert_eq!(url(None), Some("plain"));
    }

    #[test]
    fn unpatched_binary_has_no_bundle_type() {
        if cfg!(target_os = "macos") {
            assert_eq!(bundle_type(), Some(BundleType::App));
        } else {
            assert_eq!(bundle_type(), None);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_password_is_not_asked_again() {
        assert_eq!(
            classify_127("Error executing command as another user: No authentication agent found."),
            Elevated::Unavailable
        );
        assert!(matches!(
            classify_127("Error executing command as another user: Not authorized\n\nThis incident has been reported."),
            Elevated::Failed(_)
        ));
        assert_eq!(
            classify_127("Refusing to render service to dead parents."),
            Elevated::Unavailable
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn packages_go_through_the_package_manager() {
        let (prog, args) = package_command("deb", std::path::Path::new("/tmp/x/azalea.deb"));
        assert!(prog.starts_with('/') || prog == "dpkg");
        assert_eq!(args.last().map(String::as_str), Some("/tmp/x/azalea.deb"));
        if prog.ends_with("apt-get") {
            assert!(args.contains(&"--allow-downgrades".to_string()));
        }
    }

    #[test]
    fn rejects_a_signature_that_is_not_minisign() {
        assert!(verify(b"not the package", "bm90IGEgc2lnbmF0dXJl", "0.2.2").is_err());
    }
}
