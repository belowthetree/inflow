use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::error::{Result, UpdaterError};
use crate::manifest::InstallKind;

/// Information needed by the detached platform helper to finish applying a staged update
/// once the main desktop process has exited cleanly.
#[derive(Debug, Clone)]
pub struct ApplyRequest {
    pub target_pid: u32,
    pub install_kind: InstallKind,
    /// Windows `.exe`/`.msi`/portable staging directory, or macOS staged `inflow.app` directory.
    pub payload_path: PathBuf,
    /// Windows installation directory (`inflow-desktop.exe`'s parent), or macOS target `.app` bundle path.
    pub app_dir: PathBuf,
    /// Full path to executable to re-launch after installation (or `.app` bundle on macOS).
    pub exe_path: PathBuf,
    /// Path where the temporary updater helper script is written.
    pub script_path: PathBuf,
    /// Diagnostic log file written by the updater helper script.
    pub log_path: PathBuf,
}

/// PowerShell script template run detached after `inflow-desktop.exe` initiates shutdown.
pub fn build_apply_script_content() -> &'static str {
    r#"param(
    [int]$TargetPid = 0,
    [Parameter(Mandatory = $true)]
    [ValidateSet('nsis', 'msi', 'portable')]
    [string]$InstallKind,
    [Parameter(Mandatory = $true)]
    [string]$PayloadPath,
    [Parameter(Mandatory = $true)]
    [string]$AppDir,
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [Parameter(Mandatory = $true)]
    [string]$LogPath,
    [switch]$SkipLaunch
)

$ErrorActionPreference = 'Stop'

function Write-UpdateLog([string]$Message) {
    $dir = Split-Path -Parent $LogPath
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        try {
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
        }
        catch {
            return
        }
    }
    $resolvedLogPath = if ([System.IO.Path]::IsPathRooted($LogPath)) {
        $LogPath
    }
    else {
        Join-Path (Get-Location -PSProvider FileSystem).ProviderPath $LogPath
    }
    $line = "[{0}] {1}" -f ([DateTime]::UtcNow.ToString('o')), $Message
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    # Windows PowerShell 5.1 Add-Content opens with FileShare.None and throws
    # GetContentWriterIOError when any concurrent reader (e.g. fs::read_to_string
    # or an AV scanner) holds the file open. Open explicitly with shared access
    # and retry briefly for transient exclusive locks.
    $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        $stream = $null
        $writer = $null
        try {
            $stream = [System.IO.File]::Open($resolvedLogPath, [System.IO.FileMode]::Append, [System.IO.FileAccess]::Write, $share)
            $writer = New-Object System.IO.StreamWriter($stream, $utf8NoBom)
            $writer.WriteLine($line)
            $writer.Flush()
            return
        }
        catch {
            if ($attempt -lt 19) {
                Start-Sleep -Milliseconds 25
            }
        }
        finally {
            if ($null -ne $writer) {
                $writer.Dispose()
            }
            elseif ($null -ne $stream) {
                $stream.Dispose()
            }
        }
    }
}

Write-UpdateLog "Updater helper started: kind=$InstallKind pid=$TargetPid payload=$PayloadPath appDir=$AppDir"

if ($TargetPid -gt 0) {
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        $proc = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
        if ($null -eq $proc) { break }
        Start-Sleep -Milliseconds 500
    }
    if ($null -ne (Get-Process -Id $TargetPid -ErrorAction SilentlyContinue)) {
        Write-UpdateLog "Target PID $TargetPid did not exit within 30s; aborting update safely."
        exit 1
    }
}

try {
    if ($InstallKind -eq 'nsis') {
        $proc = Start-Process -FilePath $PayloadPath -ArgumentList '/S' -Wait -PassThru
        if ($proc.ExitCode -ne 0) {
            throw "NSIS installer exited with code $($proc.ExitCode)"
        }
    }
    elseif ($InstallKind -eq 'msi') {
        $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/i', $PayloadPath, '/qb') -Wait -PassThru
        if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
            throw "MSI installer exited with code $($proc.ExitCode)"
        }
    }
    elseif ($InstallKind -eq 'portable') {
        $required = @('inflow-desktop.exe', 'inflow.exe', 'whisper-cli.exe', 'pdfium.dll', 'DirectML.dll')
        foreach ($name in $required) {
            $src = Join-Path $PayloadPath $name
            if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
                throw "Staged portable payload missing required file: $name"
            }
        }

        $managed = @('inflow-desktop.exe', 'inflow.exe', 'whisper-cli.exe', 'pdfium.dll', 'DirectML.dll', 'README.txt', '.portable')
        $managedDirs = @('browser-clipper')
        $backupDir = Join-Path $AppDir '.update-backup'
        if (Test-Path -LiteralPath $backupDir) {
            Remove-Item -LiteralPath $backupDir -Recurse -Force
        }
        New-Item -ItemType Directory -Path $backupDir -Force | Out-Null

        $backedUp = @()
        foreach ($name in $managed) {
            $dst = Join-Path $AppDir $name
            if (Test-Path -LiteralPath $dst -PathType Leaf) {
                Copy-Item -LiteralPath $dst -Destination (Join-Path $backupDir $name) -Force
                $backedUp += $name
            }
        }
        $backedUpDirs = @()
        foreach ($dirName in $managedDirs) {
            $dstDir = Join-Path $AppDir $dirName
            if (Test-Path -LiteralPath $dstDir -PathType Container) {
                Copy-Item -LiteralPath $dstDir -Destination (Join-Path $backupDir $dirName) -Recurse -Force
                $backedUpDirs += $dirName
            }
        }

        try {
            foreach ($name in $managed) {
                $src = Join-Path $PayloadPath $name
                if (Test-Path -LiteralPath $src -PathType Leaf) {
                    $dst = Join-Path $AppDir $name
                    Copy-Item -LiteralPath $src -Destination $dst -Force
                }
            }
            foreach ($dirName in $managedDirs) {
                $srcDir = Join-Path $PayloadPath $dirName
                if (Test-Path -LiteralPath $srcDir -PathType Container) {
                    $dstDir = Join-Path $AppDir $dirName
                    $dstNew = "$dstDir.new"
                    if (Test-Path -LiteralPath $dstNew) {
                        Remove-Item -LiteralPath $dstNew -Recurse -Force
                    }
                    Copy-Item -LiteralPath $srcDir -Destination $dstNew -Recurse -Force
                    if (Test-Path -LiteralPath $dstDir) {
                        Remove-Item -LiteralPath $dstDir -Recurse -Force
                    }
                    Move-Item -LiteralPath $dstNew -Destination $dstDir -Force
                }
            }
        }
        catch {
            Write-UpdateLog "Portable copy failed ($($_.Exception.Message)); rolling back."
            foreach ($name in $backedUp) {
                $bak = Join-Path $backupDir $name
                $dst = Join-Path $AppDir $name
                if (Test-Path -LiteralPath $bak -PathType Leaf) {
                    try {
                        Copy-Item -LiteralPath $bak -Destination $dst -Force
                    }
                    catch {
                        Write-UpdateLog "Rollback failed for ${name}: $($_.Exception.Message)"
                    }
                }
            }
            foreach ($dirName in $managedDirs) {
                $dstDir = Join-Path $AppDir $dirName
                $dstNew = "$dstDir.new"
                if (Test-Path -LiteralPath $dstNew) {
                    Remove-Item -LiteralPath $dstNew -Recurse -Force -ErrorAction SilentlyContinue
                }
            }
            foreach ($dirName in $backedUpDirs) {
                $bakDir = Join-Path $backupDir $dirName
                $dstDir = Join-Path $AppDir $dirName
                if (Test-Path -LiteralPath $bakDir -PathType Container) {
                    try {
                        if (Test-Path -LiteralPath $dstDir) {
                            Remove-Item -LiteralPath $dstDir -Recurse -Force
                        }
                        Copy-Item -LiteralPath $bakDir -Destination $dstDir -Recurse -Force
                    }
                    catch {
                        Write-UpdateLog "Rollback failed for dir ${dirName}: $($_.Exception.Message)"
                    }
                }
            }
            throw
        }

        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $PayloadPath -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-UpdateLog "Update applied successfully."
    if (-not $SkipLaunch -and (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        Start-Process -FilePath $ExePath -WorkingDirectory $AppDir | Out-Null
        Write-UpdateLog "Relaunched $ExePath"
    }
    exit 0
}
catch {
    Write-UpdateLog "Update apply error: $($_.Exception.Message)"
    exit 1
}
"#
}

/// POSIX `/bin/sh` script template run detached after macOS `inflow-desktop` initiates shutdown.
pub fn build_macos_apply_script_content() -> &'static str {
    r#"#!/bin/sh
set -u

TARGET_PID="${1:-0}"
INSTALL_KIND="${2:-}"
PAYLOAD_APP="${3:-}"
TARGET_APP="${4:-}"
RELAUNCH_TARGET="${5:-}"
LOG_PATH="${6:-}"
SKIP_LAUNCH="${7:-}"

log_msg() {
  ts="$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || echo "unknown")"
  if [ -n "$LOG_PATH" ]; then
    log_dir="$(dirname "$LOG_PATH" 2>/dev/null || true)"
    if [ -n "$log_dir" ] && [ ! -d "$log_dir" ]; then
      mkdir -p "$log_dir" 2>/dev/null || true
    fi
    printf '[%s] %s\n' "$ts" "$1" >> "$LOG_PATH" 2>/dev/null || true
  fi
}

log_msg "macOS updater helper started: kind=$INSTALL_KIND pid=$TARGET_PID payload=$PAYLOAD_APP target=$TARGET_APP"

if [ "$INSTALL_KIND" != "macos_app" ]; then
  log_msg "Unsupported install kind: $INSTALL_KIND"
  exit 1
fi

if [ -z "$PAYLOAD_APP" ] || [ ! -d "$PAYLOAD_APP" ] || [ ! -f "$PAYLOAD_APP/Contents/Info.plist" ]; then
  log_msg "Missing or invalid staged payload bundle: $PAYLOAD_APP"
  exit 1
fi

if [ -z "$TARGET_APP" ]; then
  log_msg "Target app bundle path is empty"
  exit 1
fi

case "$TARGET_PID" in
  ''|*[!0-9]*)
    TARGET_PID=0
    ;;
esac

if [ "$TARGET_PID" -gt 0 ]; then
  i=0
  while [ "$i" -lt 150 ]; do
    if ! kill -0 "$TARGET_PID" 2>/dev/null; then
      break
    fi
    sleep 0.2
    i=$((i + 1))
  done
  if kill -0 "$TARGET_PID" 2>/dev/null; then
    log_msg "Timed out waiting for pid $TARGET_PID to exit"
    exit 1
  fi
fi

TARGET_PARENT="$(dirname "$TARGET_APP")"
if [ ! -d "$TARGET_PARENT" ]; then
  log_msg "Target parent directory does not exist: $TARGET_PARENT"
  exit 1
fi

STAGE_TMP="$TARGET_PARENT/.inflow-update-stage.$$"
BACKUP_APP="$TARGET_PARENT/.inflow-update-backup.$$"
rm -rf "$STAGE_TMP" "$BACKUP_APP" 2>/dev/null || true

if ! /usr/bin/ditto "$PAYLOAD_APP" "$STAGE_TMP"; then
  log_msg "ditto failed copying staged bundle to $STAGE_TMP"
  rm -rf "$STAGE_TMP" 2>/dev/null || true
  exit 1
fi

/usr/bin/xattr -dr com.apple.quarantine "$STAGE_TMP" 2>/dev/null || true

HAD_BACKUP=0
if [ -e "$TARGET_APP" ]; then
  if ! mv "$TARGET_APP" "$BACKUP_APP"; then
    log_msg "Failed to move existing bundle to backup: $BACKUP_APP"
    rm -rf "$STAGE_TMP" 2>/dev/null || true
    exit 1
  fi
  HAD_BACKUP=1
fi

SWAP_OK=1
if [ "${INFLOW_UPDATER_TEST_FAIL_SWAP:-0}" = "1" ]; then
  SWAP_OK=0
elif ! mv "$STAGE_TMP" "$TARGET_APP"; then
  SWAP_OK=0
fi

if [ "$SWAP_OK" -ne 1 ]; then
  log_msg "Failed swapping staged bundle into $TARGET_APP; rolling back"
  if [ "$HAD_BACKUP" -eq 1 ] && [ -e "$BACKUP_APP" ]; then
    mv "$BACKUP_APP" "$TARGET_APP" 2>/dev/null || true
  fi
  rm -rf "$STAGE_TMP" 2>/dev/null || true
  exit 1
fi

rm -rf "$BACKUP_APP" 2>/dev/null || true
PAYLOAD_PARENT="$(dirname "$PAYLOAD_APP")"
rm -rf "$PAYLOAD_APP" 2>/dev/null || true
rmdir "$PAYLOAD_PARENT" 2>/dev/null || true

log_msg "macOS update applied cleanly to $TARGET_APP"

if [ "$SKIP_LAUNCH" != "--skip-launch" ]; then
  LAUNCH_TARGET="$TARGET_APP"
  if [ ! -d "$LAUNCH_TARGET" ] && [ -n "$RELAUNCH_TARGET" ]; then
    LAUNCH_TARGET="$RELAUNCH_TARGET"
  fi
  if [ -e "$LAUNCH_TARGET" ]; then
    /usr/bin/open -n "$LAUNCH_TARGET"
    log_msg "Relaunched $LAUNCH_TARGET"
  fi
fi

exit 0
"#
}

/// Write the platform-appropriate update helper script and spawn it detached.
pub fn spawn_apply_update(req: &ApplyRequest) -> Result<()> {
    match req.install_kind {
        InstallKind::Dev => Err(UpdaterError::UnsupportedInstallKind(
            "开发调试模式不支持自动替换，请手动更新源码。".to_owned(),
        )),
        InstallKind::MacosApp => spawn_macos_apply_update(req),
        InstallKind::Nsis | InstallKind::Msi | InstallKind::Portable => {
            spawn_windows_apply_update(req)
        }
    }
}

fn spawn_macos_apply_update(req: &ApplyRequest) -> Result<()> {
    #[cfg(not(unix))]
    {
        let _ = req;
        Err(UpdaterError::UnsupportedInstallKind(
            "当前操作系统不支持执行 macOS 更新脚本。".to_owned(),
        ))
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        if let Some(parent) = req.script_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(
            &req.script_path,
            build_macos_apply_script_content().as_bytes(),
        )?;
        let mut perms = fs::metadata(&req.script_path)?.permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&req.script_path, perms)?;

        let nohup = if cfg!(target_os = "macos") {
            "/usr/bin/nohup"
        } else {
            "nohup"
        };
        let mut cmd = Command::new(nohup);
        cmd.arg("/bin/sh")
            .arg(&req.script_path)
            .arg(req.target_pid.to_string())
            .arg(req.install_kind.as_str())
            .arg(&req.payload_path)
            .arg(&req.app_dir)
            .arg(&req.exe_path)
            .arg(&req.log_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        cmd.spawn().map_err(|e| {
            UpdaterError::Io(std::io::Error::new(
                e.kind(),
                format!("无法启动 macOS 更新安装程序：{e}"),
            ))
        })?;

        Ok(())
    }
}

fn spawn_windows_apply_update(req: &ApplyRequest) -> Result<()> {
    #[cfg(not(windows))]
    {
        let _ = req;
        Err(UpdaterError::UnsupportedInstallKind(
            "当前操作系统不支持执行 Windows PowerShell 更新脚本。".to_owned(),
        ))
    }

    #[cfg(windows)]
    {
        spawn_windows_apply_update_child(req).map(|_| ())
    }
}

#[cfg(windows)]
fn spawn_windows_apply_update_child(req: &ApplyRequest) -> Result<std::process::Child> {
    use std::os::windows::process::CommandExt;

    if let Some(parent) = req.script_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut script_bytes = vec![0xEF, 0xBB, 0xBF];
    script_bytes.extend_from_slice(build_apply_script_content().as_bytes());
    fs::write(&req.script_path, &script_bytes)?;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ])
    .arg(&req.script_path)
    .args(["-TargetPid", &req.target_pid.to_string()])
    .args(["-InstallKind", req.install_kind.as_str()])
    .arg("-PayloadPath")
    .arg(&req.payload_path)
    .arg("-AppDir")
    .arg(&req.app_dir)
    .arg("-ExePath")
    .arg(&req.exe_path)
    .arg("-LogPath")
    .arg(&req.log_path)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Never combine this with DETACHED_PROCESS: powershell.exe then stops during
    // console-host startup (only event 40961), so the -File script never runs.
    cmd.creation_flags(CREATE_NO_WINDOW);

    cmd.spawn().map_err(|e| {
        UpdaterError::Io(std::io::Error::new(
            e.kind(),
            format!("无法启动更新安装程序：{e}"),
        ))
    })
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::{build_apply_script_content, spawn_windows_apply_update_child, ApplyRequest};
    use crate::manifest::InstallKind;
    use crate::portable::REQUIRED_PORTABLE_FILES;
    use crate::test_tempdir;

    #[test]
    fn script_parses_cleanly_in_windows_powershell() {
        let tmp = test_tempdir();
        let script = tmp.path().join("apply.ps1");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(build_apply_script_content().as_bytes());
        fs::write(&script, &bytes).unwrap();

        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "$e = $null; $t = $null; $null = [System.Management.Automation.Language.Parser]::ParseFile('{}', [ref]$t, [ref]$e); if ($e.Count -gt 0) {{ $e | Out-String | Write-Error; exit 1 }}",
                    script.display()
                ),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "PowerShell parse errors: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn portable_apply_script_replaces_and_rolls_back() {
        let tmp = test_tempdir();
        let script = tmp.path().join("apply.ps1");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(build_apply_script_content().as_bytes());
        fs::write(&script, &bytes).unwrap();

        let app_dir = tmp.path().join("app");
        let staging = tmp.path().join("staging");
        let log_path = tmp.path().join("updater.log");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&staging).unwrap();

        for name in REQUIRED_PORTABLE_FILES {
            fs::write(app_dir.join(name), format!("old-{name}")).unwrap();
            fs::write(staging.join(name), format!("new-{name}")).unwrap();
        }
        fs::write(app_dir.join("README.txt"), "old-readme").unwrap();
        fs::write(staging.join("README.txt"), "new-readme").unwrap();
        fs::write(staging.join(".portable"), "inflow-portable\n").unwrap();
        fs::write(app_dir.join("user-custom-note.txt"), "keep-me").unwrap();
        fs::create_dir_all(app_dir.join("browser-clipper")).unwrap();
        fs::write(
            app_dir.join("browser-clipper").join("manifest.json"),
            "old-manifest",
        )
        .unwrap();
        fs::write(app_dir.join("browser-clipper").join("stale.js"), "stale").unwrap();
        fs::create_dir_all(staging.join("browser-clipper")).unwrap();
        fs::write(
            staging.join("browser-clipper").join("manifest.json"),
            "new-manifest",
        )
        .unwrap();

        // 1. Rollback test: lock target `DirectML.dll` exclusively in this process so copying over it fails mid-way.
        {
            #[cfg(windows)]
            use std::os::windows::fs::OpenOptionsExt;
            let mut opts = fs::OpenOptions::new();
            opts.read(true).write(true);
            #[cfg(windows)]
            opts.share_mode(0);
            let _lock = opts.open(app_dir.join("DirectML.dll")).unwrap();

            let status = Command::new("powershell.exe")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                .args([
                    "-TargetPid",
                    "0",
                    "-InstallKind",
                    "portable",
                    "-PayloadPath",
                ])
                .arg(&staging)
                .arg("-AppDir")
                .arg(&app_dir)
                .arg("-ExePath")
                .arg(app_dir.join("inflow-desktop.exe"))
                .arg("-LogPath")
                .arg(&log_path)
                .arg("-SkipLaunch")
                .status()
                .unwrap();
            assert!(!status.success(), "locked target file must fail update");
        }
        // `inflow-desktop.exe` (copied before `DirectML.dll`) must be rolled back to `old-inflow-desktop.exe`!
        assert_eq!(
            fs::read_to_string(app_dir.join("inflow-desktop.exe")).unwrap(),
            "old-inflow-desktop.exe"
        );
        assert_eq!(
            fs::read_to_string(app_dir.join("user-custom-note.txt")).unwrap(),
            "keep-me"
        );
        assert_eq!(
            fs::read_to_string(app_dir.join("browser-clipper").join("manifest.json")).unwrap(),
            "old-manifest"
        );
        assert!(app_dir.join("browser-clipper").join("stale.js").is_file());

        // 2. Clean success path after lock is released.
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .args([
                "-TargetPid",
                "0",
                "-InstallKind",
                "portable",
                "-PayloadPath",
            ])
            .arg(&staging)
            .arg("-AppDir")
            .arg(&app_dir)
            .arg("-ExePath")
            .arg(app_dir.join("inflow-desktop.exe"))
            .arg("-LogPath")
            .arg(&log_path)
            .arg("-SkipLaunch")
            .status()
            .unwrap();
        assert!(status.success(), "portable apply should succeed cleanly");

        for name in REQUIRED_PORTABLE_FILES {
            assert_eq!(
                fs::read_to_string(app_dir.join(name)).unwrap(),
                format!("new-{name}")
            );
        }
        assert!(app_dir.join(".portable").is_file());
        assert_eq!(
            fs::read_to_string(app_dir.join("user-custom-note.txt")).unwrap(),
            "keep-me"
        );
        assert_eq!(
            fs::read_to_string(app_dir.join("browser-clipper").join("manifest.json")).unwrap(),
            "new-manifest"
        );
        assert!(!app_dir.join("browser-clipper").join("stale.js").exists());
        assert!(!app_dir.join(".update-backup").exists());
        assert!(!staging.exists());
    }

    fn wait_for_helper_exit(
        child: &mut std::process::Child,
        timeout: Duration,
        log_path: &std::path::Path,
        staging: &std::path::Path,
    ) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().expect("poll PowerShell helper") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let log = fs::read_to_string(log_path).unwrap_or_else(|e| format!("<{e}>"));
                panic!(
                    "PowerShell helper did not exit within {timeout:?} (staging_exists={}, log={log:?})",
                    staging.exists()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn spawned_portable_apply_helper_executes_the_powershell_script() {
        let tmp = test_tempdir();
        let app_dir = tmp.path().join("app");
        let staging = tmp.path().join("staging");
        let updates_dir = tmp.path().join("updates");
        let script_path = updates_dir.join("apply-update.ps1");
        let log_path = updates_dir.join("apply-update.log");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&staging).unwrap();

        for name in REQUIRED_PORTABLE_FILES {
            fs::write(app_dir.join(name), format!("old-{name}")).unwrap();
            fs::write(staging.join(name), format!("new-{name}")).unwrap();
        }
        fs::write(staging.join("README.txt"), "new-readme").unwrap();
        fs::write(staging.join(".portable"), "inflow-portable\n").unwrap();

        let req = ApplyRequest {
            target_pid: 0,
            install_kind: InstallKind::Portable,
            payload_path: staging.clone(),
            app_dir: app_dir.clone(),
            // Missing target prevents the helper from launching a process during tests.
            exe_path: app_dir.join("skip-test-launch.exe"),
            script_path: script_path.clone(),
            log_path: log_path.clone(),
        };

        let mut child = spawn_windows_apply_update_child(&req).unwrap();
        let status = wait_for_helper_exit(&mut child, Duration::from_secs(20), &log_path, &staging);
        let log = fs::read_to_string(&log_path).unwrap_or_else(|e| {
            panic!(
                "missing updater log after helper exit ({status}, staging_exists={}): {e}",
                staging.exists()
            )
        });
        assert!(
            status.success(),
            "PowerShell helper exited with {status}; log={log:?}"
        );
        assert!(log.contains("Updater helper started"), "{log}");
        assert!(log.contains("Update applied successfully."), "{log}");
        assert!(script_path.is_file());

        for name in REQUIRED_PORTABLE_FILES {
            assert_eq!(
                fs::read_to_string(app_dir.join(name)).unwrap(),
                format!("new-{name}")
            );
        }
        assert!(app_dir.join(".portable").is_file());
        assert!(!staging.exists());
        assert!(!app_dir.join(".update-backup").exists());
    }

    #[test]
    fn write_update_log_succeeds_while_log_file_is_open_for_shared_read() {
        let tmp = test_tempdir();
        let app_dir = tmp.path().join("app");
        let staging = tmp.path().join("staging");
        let updates_dir = tmp.path().join("updates");
        let script_path = updates_dir.join("apply-update.ps1");
        let log_path = updates_dir.join("apply-update.log");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&updates_dir).unwrap();

        for name in REQUIRED_PORTABLE_FILES {
            fs::write(app_dir.join(name), format!("old-{name}")).unwrap();
            fs::write(staging.join(name), format!("new-{name}")).unwrap();
        }
        fs::write(&log_path, "seed\n").unwrap();

        // Hold a standard Rust shared-read handle (FILE_SHARE_READ | WRITE | DELETE)
        // across the entire helper invocation to reproduce the Add-Content sharing race.
        let _reader = fs::File::open(&log_path).unwrap();

        let req = ApplyRequest {
            target_pid: 0,
            install_kind: InstallKind::Portable,
            payload_path: staging.clone(),
            app_dir: app_dir.clone(),
            exe_path: app_dir.join("skip-test-launch.exe"),
            script_path,
            log_path: log_path.clone(),
        };

        let mut child = spawn_windows_apply_update_child(&req).unwrap();
        let status = wait_for_helper_exit(&mut child, Duration::from_secs(20), &log_path, &staging);
        drop(_reader);

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(
            status.success(),
            "PowerShell helper exited with {status}; log={log:?}"
        );
        assert!(log.contains("Updater helper started"), "{log}");
        assert!(log.contains("Update applied successfully."), "{log}");
        assert!(!staging.exists());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::build_macos_apply_script_content;
    use crate::macos_bundle::REQUIRED_APP_BUNDLE_FILES;
    use crate::test_tempdir;

    #[test]
    fn macos_script_passes_sh_syntax_check() {
        let tmp = test_tempdir();
        let script = tmp.path().join("apply.sh");
        fs::write(&script, build_macos_apply_script_content().as_bytes()).unwrap();
        let output = Command::new("/bin/sh")
            .args(["-n"])
            .arg(&script)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "sh -n parse error: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn macos_apply_script_replaces_bundle_and_rolls_back_on_swap_failure() {
        let tmp = test_tempdir();
        let script = tmp.path().join("apply.sh");
        fs::write(&script, build_macos_apply_script_content().as_bytes()).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o700);
        fs::set_permissions(&script, perms).unwrap();

        let install_parent = tmp.path().join("apps");
        let target_app = install_parent.join("inflow.app");
        let staging_dir = tmp.path().join("updates/staging");
        let staged_app = staging_dir.join("inflow.app");
        let log_path = tmp.path().join("updates/updater.log");
        fs::create_dir_all(&install_parent).unwrap();

        for rel in REQUIRED_APP_BUNDLE_FILES {
            let old_p = target_app.join(rel);
            fs::create_dir_all(old_p.parent().unwrap()).unwrap();
            fs::write(&old_p, format!("old-{rel}")).unwrap();

            let new_p = staged_app.join(rel);
            fs::create_dir_all(new_p.parent().unwrap()).unwrap();
            fs::write(&new_p, format!("new-{rel}")).unwrap();
        }
        fs::write(target_app.join("Contents/old-only.txt"), "legacy").unwrap();

        // 1. Simulated swap failure must roll back cleanly to old bundle.
        let status = Command::new("/bin/sh")
            .env("INFLOW_UPDATER_TEST_FAIL_SWAP", "1")
            .arg(&script)
            .args(["0", "macos_app"])
            .arg(&staged_app)
            .arg(&target_app)
            .arg(&target_app)
            .arg(&log_path)
            .arg("--skip-launch")
            .status()
            .unwrap();
        assert!(!status.success());
        assert_eq!(
            fs::read_to_string(target_app.join("Contents/Info.plist")).unwrap(),
            "old-Contents/Info.plist"
        );
        assert!(target_app.join("Contents/old-only.txt").is_file());
        assert!(staged_app.is_dir());

        // 2. Clean swap succeeds, removes obsolete files and staging dir, and leaves no backup behind.
        let status = Command::new("/bin/sh")
            .arg(&script)
            .args(["0", "macos_app"])
            .arg(&staged_app)
            .arg(&target_app)
            .arg(&target_app)
            .arg(&log_path)
            .arg("--skip-launch")
            .status()
            .unwrap();
        assert!(status.success());
        for rel in REQUIRED_APP_BUNDLE_FILES {
            assert_eq!(
                fs::read_to_string(target_app.join(rel)).unwrap(),
                format!("new-{rel}")
            );
        }
        assert!(!target_app.join("Contents/old-only.txt").exists());
        assert!(!staged_app.exists());
        assert!(!staging_dir.exists());
        let leftover_backups: Vec<_> = fs::read_dir(&install_parent)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".inflow-update-")
            })
            .collect();
        assert!(leftover_backups.is_empty());
    }
}
