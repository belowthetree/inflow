use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process;

use inflow_updater::changelog::extract_changelog_section;
use inflow_updater::crypto::{generate_keypair, sign_bytes, verify_bytes, BUILTIN_PUBLIC_KEYS};
use inflow_updater::manifest::{
    AssetEntry, PlatformAssets, UpdateChannel, UpdateManifest, MANIFEST_SCHEMA_VERSION,
};
use inflow_updater::semver::SemVer;
use inflow_updater::{PLATFORM_MACOS_ARM64, PLATFORM_WINDOWS_X64};
use sha2::{Digest, Sha256};

fn main() {
    let mut args = env::args().skip(1);
    let Some(subcommand) = args.next() else {
        eprintln!("Usage: inflow-updater-sign <keygen|build-manifest|verify|compare-semver> ...");
        process::exit(2);
    };

    let rest: Vec<String> = args.collect();
    match subcommand.as_str() {
        "keygen" => cmd_keygen(&rest),
        "build-manifest" => cmd_build_manifest(&rest),
        "verify" => cmd_verify(&rest),
        "compare-semver" => cmd_compare_semver(&rest),
        other => {
            eprintln!("Unknown subcommand: {other}");
            process::exit(2);
        }
    }
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            return iter.next().cloned();
        }
    }
    None
}

fn cmd_keygen(args: &[String]) {
    let Some(private_out) = flag_value(args, "--private-out") else {
        eprintln!("Missing required flag --private-out <path>");
        process::exit(2);
    };
    let (priv_b64, pub_b64) = match generate_keypair() {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("Failed to generate keypair: {e}");
            process::exit(1);
        }
    };
    let out_path = Path::new(&private_out);
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = fs::create_dir_all(parent) {
                eprintln!("Failed to create key output dir: {e}");
                process::exit(1);
            }
        }
    }
    if let Err(e) = fs::write(out_path, format!("{priv_b64}\n")) {
        eprintln!("Failed to write private key: {e}");
        process::exit(1);
    }
    println!("PUBLIC_KEY={pub_b64}");
}

fn hash_asset(path: &Path, repo: &str, tag: &str) -> Result<AssetEntry, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid file name for {}", path.display()))?
        .to_owned();
    let mut f = fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sha256 = format!("{:x}", hasher.finalize());
    let url = format!("https://github.com/{repo}/releases/download/{tag}/{file_name}");
    Ok(AssetEntry {
        file_name,
        url,
        size: meta.len(),
        sha256,
    })
}

fn cmd_build_manifest(args: &[String]) {
    let version = flag_value(args, "--version").unwrap_or_else(|| {
        eprintln!("Missing --version");
        process::exit(2);
    });
    let tag = flag_value(args, "--tag").unwrap_or_else(|| format!("v{version}"));
    let channel_str = flag_value(args, "--channel").unwrap_or_else(|| "stable".to_owned());
    let channel = match channel_str.as_str() {
        "stable" => UpdateChannel::Stable,
        "prerelease" => UpdateChannel::Prerelease,
        other => {
            eprintln!("Invalid --channel `{other}`");
            process::exit(2);
        }
    };
    let repo = flag_value(args, "--repo").unwrap_or_else(|| "belowthetree/inflow".to_owned());
    let out = flag_value(args, "--out").unwrap_or_else(|| {
        eprintln!("Missing --out");
        process::exit(2);
    });
    let sig_out = flag_value(args, "--sig-out").unwrap_or_else(|| format!("{out}.sig"));

    let changelog_notes = flag_value(args, "--changelog")
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|md| extract_changelog_section(&md, &version));
    let notes = changelog_notes.unwrap_or_else(|| {
        format!("信息流 · inflow {tag}\n\n包含当前渠道构建的安装包与更新清单。")
    });
    let mut notes_by_locale = BTreeMap::new();
    if let Some(en_notes) = flag_value(args, "--changelog-en")
        .filter(|s| !s.trim().is_empty())
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|md| extract_changelog_section(&md, &version))
        .filter(|s| !s.trim().is_empty())
    {
        notes_by_locale.insert("en".to_owned(), en_notes);
    }

    let nsis = flag_value(args, "--windows-nsis")
        .or_else(|| flag_value(args, "--nsis"))
        .filter(|s| !s.trim().is_empty())
        .map(|p| hash_asset(Path::new(&p), &repo, &tag))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("NSIS asset error: {e}");
            process::exit(1);
        });
    let msi = flag_value(args, "--windows-msi")
        .or_else(|| flag_value(args, "--msi"))
        .filter(|s| !s.trim().is_empty())
        .map(|p| hash_asset(Path::new(&p), &repo, &tag))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("MSI asset error: {e}");
            process::exit(1);
        });
    let portable = flag_value(args, "--windows-portable")
        .or_else(|| flag_value(args, "--portable"))
        .filter(|s| !s.trim().is_empty())
        .map(|p| hash_asset(Path::new(&p), &repo, &tag))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("Portable asset error: {e}");
            process::exit(1);
        });
    let app_tar_gz = flag_value(args, "--macos-arm64-app")
        .filter(|s| !s.trim().is_empty())
        .map(|p| hash_asset(Path::new(&p), &repo, &tag))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("macOS app bundle archive error: {e}");
            process::exit(1);
        });
    let dmg = flag_value(args, "--macos-arm64-dmg")
        .filter(|s| !s.trim().is_empty())
        .map(|p| hash_asset(Path::new(&p), &repo, &tag))
        .transpose()
        .unwrap_or_else(|e| {
            eprintln!("macOS DMG asset error: {e}");
            process::exit(1);
        });

    let mut platforms = BTreeMap::new();
    let windows_assets = PlatformAssets {
        nsis,
        msi,
        portable,
        ..Default::default()
    };
    if !windows_assets.is_empty() {
        platforms.insert(PLATFORM_WINDOWS_X64.to_owned(), windows_assets);
    }

    let macos_assets = PlatformAssets {
        app_tar_gz,
        dmg,
        ..Default::default()
    };
    if !macos_assets.is_empty() {
        platforms.insert(PLATFORM_MACOS_ARM64.to_owned(), macos_assets);
    }

    if platforms.is_empty() {
        eprintln!(
            "At least one asset must be provided (--windows-nsis/--nsis, --windows-msi/--msi, --windows-portable/--portable, --macos-arm64-app, --macos-arm64-dmg)"
        );
        process::exit(2);
    }

    let manifest = UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        version: version.clone(),
        tag: tag.clone(),
        channel,
        published_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        release_url: format!("https://github.com/{repo}/releases/tag/{tag}"),
        notes,
        notes_by_locale,
        platforms,
    };

    if let Err(e) = manifest.validate(&repo) {
        eprintln!("Generated manifest validation failed: {e}");
        process::exit(1);
    }

    let json_bytes = serde_json::to_vec_pretty(&manifest).unwrap_or_else(|e| {
        eprintln!("Serialize manifest failed: {e}");
        process::exit(1);
    });

    let signing_key = env::var("INFLOW_UPDATER_SIGNING_KEY").unwrap_or_else(|_| {
        eprintln!("Missing INFLOW_UPDATER_SIGNING_KEY environment variable");
        process::exit(1);
    });
    let sig_b64 = sign_bytes(&signing_key, &json_bytes).unwrap_or_else(|e| {
        eprintln!("Signing failed: {e}");
        process::exit(1);
    });

    for path_str in [&out, &sig_out] {
        let p = PathBuf::from(path_str);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(parent) {
                    eprintln!("Create output parent dir failed: {e}");
                    process::exit(1);
                }
            }
        }
    }
    if let Err(e) = fs::write(&out, &json_bytes) {
        eprintln!("Write manifest failed: {e}");
        process::exit(1);
    }
    if let Err(e) = fs::write(&sig_out, format!("{sig_b64}\n")) {
        eprintln!("Write signature failed: {e}");
        process::exit(1);
    }
    println!("Built signed manifest `{out}` and signature `{sig_out}`");
}

fn cmd_verify(args: &[String]) {
    let manifest_path = flag_value(args, "--manifest").unwrap_or_else(|| {
        eprintln!("Missing --manifest");
        process::exit(2);
    });
    let sig_path = flag_value(args, "--sig").unwrap_or_else(|| {
        eprintln!("Missing --sig");
        process::exit(2);
    });
    let payload = fs::read(&manifest_path).unwrap_or_else(|e| {
        eprintln!("Cannot read manifest: {e}");
        process::exit(1);
    });
    let sig_b64 = fs::read_to_string(&sig_path).unwrap_or_else(|e| {
        eprintln!("Cannot read signature: {e}");
        process::exit(1);
    });

    let result = if let Some(pk) = flag_value(args, "--pubkey") {
        verify_bytes(&payload, &sig_b64, &[pk.as_str()])
    } else {
        verify_bytes(&payload, &sig_b64, BUILTIN_PUBLIC_KEYS)
    };
    if let Err(e) = result {
        eprintln!("Verification failed: {e}");
        process::exit(1);
    }
    println!("Signature OK");
}

fn cmd_compare_semver(args: &[String]) {
    if args.len() != 2 {
        eprintln!("Usage: compare-semver <a> <b>");
        process::exit(2);
    }
    let a = SemVer::parse(&args[0]).unwrap_or_else(|e| {
        eprintln!("Invalid version `{}`: {e}", args[0]);
        process::exit(2);
    });
    let b = SemVer::parse(&args[1]).unwrap_or_else(|e| {
        eprintln!("Invalid version `{}`: {e}", args[1]);
        process::exit(2);
    });
    use std::cmp::Ordering;
    match a.cmp(&b) {
        Ordering::Greater => process::exit(0),
        Ordering::Equal => process::exit(10),
        Ordering::Less => process::exit(20),
    }
}
