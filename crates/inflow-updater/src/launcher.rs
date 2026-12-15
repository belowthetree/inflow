use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::error::{Result, UpdaterError};
use crate::manifest::InstallKind;

/// Information needed by the detached PowerShell helper to finish applying a staged update
/// once the main `inflow-desktop.exe` process has exited cleanly.
#[derive(Debug, Clone)]
pub struct ApplyRequest {
    pub target_pid: u32,
    pub install_kind: InstallKind,
    /// Installer `.exe` / `.msi` path, or extracted portable staging directory.
    pub payload_path: PathBuf,
    /// Installation directory (`inflow-desktop.exe`'s parent).
    pub app_dir: PathBuf,
    /// Full path to `inflow-desktop.exe` to re-launch after installation.
    pub exe_path: PathBuf,
    /// Path where the temporary PowerShell script is written.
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
    try {
        $dir = Split-Path -Parent $LogPath
        if ($dir -and -not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
        }
        $line = "[{0}] {1}" -f ([DateTime]::UtcNow.ToString('o')), $Message
        Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
    }
    catch {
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

        try {
            foreach ($name in $managed) {
                $src = Join-Path $PayloadPath $name
                if (Test-Path -LiteralPath $src -PathType Leaf) {
                    $dst = Join-Path $AppDir $name
                    Copy-Item -LiteralPath $src -Destination $dst -Force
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

/// Write the update helper script (UTF-8 with BOM for Windows PowerShell 5.1) and spawn it detached.
pub fn spawn_apply_update(req: &ApplyRequest) -> Result<()> {
    if req.install_kind == InstallKind::Dev {
        return Err(UpdaterError::UnsupportedInstallKind(
            "开发调试模式不支持自动替换，请手动更新源码。".to_owned(),
        ));
    }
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
    .arg(&req.log_path);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    cmd.spawn().map_err(|e| {
        UpdaterError::Io(std::io::Error::new(
            e.kind(),
            format!("无法启动更新安装程序：{e}"),
        ))
    })?;

    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::build_apply_script_content;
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
        assert!(!app_dir.join(".update-backup").exists());
        assert!(!staging.exists());
    }
}
