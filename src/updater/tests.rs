use super::apply::is_legacy_staged_self;
use super::*;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[test]
fn semver_parsing_and_comparison() {
    assert_eq!(parse_stable_semver("v0.1.0"), Some((0, 1, 0)));
    assert_eq!(parse_stable_semver("1.2.3+build9"), Some((1, 2, 3)));
    assert_eq!(parse_stable_semver("1.2"), Some((1, 2, 0)));
    assert_eq!(parse_stable_semver("0.2.0-beta.1"), None);

    assert!(is_newer_version("v0.2.0", "0.1.0"));
    assert!(is_newer_version("0.10.0", "0.2.9"));
    assert!(!is_newer_version("v0.1.0", "0.1.0"));
    assert!(!is_newer_version("0.0.9", "0.1.0"));
    assert!(!is_newer_version("0.2.0-rc.1", "0.1.0"));
}

#[test]
fn url_allowlist_enforces_https_and_github_hosts() {
    assert!(parse_allowed_https_url("https://api.github.com/repos/aidsoul/easilith/releases/latest").is_ok());
    assert!(parse_allowed_https_url("https://objects.githubusercontent.com/github-production-release-asset/123").is_ok());
    assert!(parse_allowed_https_url("https://release-assets.githubusercontent.com/github-production-release-asset/123").is_ok());
    assert!(parse_allowed_https_url("https://github-releases.githubusercontent.com/123").is_ok());
    assert!(parse_allowed_https_url("https://raw.githubusercontent.com/aidsoul/easilith/main/easilith.exe").is_err());
    assert!(parse_allowed_https_url("https://gist.githubusercontent.com/user/file").is_err());
    assert!(parse_allowed_https_url("http://github.com/aidsoul/easilith/releases").is_err());
    assert!(parse_allowed_https_url("https://user@github.com/aidsoul/easilith").is_err());
    assert!(parse_allowed_https_url("https://evil.example.com/easilith.exe").is_err());
    assert!(parse_allowed_https_url("https://github.com:8443/aidsoul/easilith").is_err());
    assert!(parse_allowed_https_url("https://a..b.githubusercontent.com/file").is_err());
    let parsed = parse_allowed_https_url("https://github.com/aidsoul/easilith/releases#latest")
        .expect("fragment should be stripped cleanly");
    assert_eq!(parsed.path_and_query, "/aidsoul/easilith/releases");
}

#[test]
fn apply_update_cli_supports_v2_and_legacy_v1_and_rejects_partial() {
    let valid_sha = "A1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00";
    let args = [
        "--wait-pid",
        "4242",
        "--staged",
        r"C:\Users\me\AppData\Local\Easilith\updates\easilith_update.exe",
        "--target",
        r"C:\Program Files\Easilith\easilith.exe",
        "--sha256",
        valid_sha,
        "--relaunch-settings",
        "--de-elevate",
    ]
    .into_iter()
    .map(OsString::from);

    let parsed = parse_apply_update_cli(args).expect("valid v2 apply-update CLI must parse");
    assert_eq!(parsed.wait_pid, 4242);
    assert_eq!(
        parsed.staged_exe,
        Some(PathBuf::from(
            r"C:\Users\me\AppData\Local\Easilith\updates\easilith_update.exe"
        ))
    );
    assert_eq!(
        parsed.target_exe,
        PathBuf::from(r"C:\Program Files\Easilith\easilith.exe")
    );
    assert_eq!(
        parsed.expected_sha256,
        Some(valid_sha.to_ascii_lowercase())
    );
    assert!(parsed.relaunch_settings);
    assert!(parsed.de_elevate_relaunch);

    // Legacy v1 handoff from older Easilith releases (no --staged, no --sha256) must parse.
    let legacy_args = [
        "--wait-pid",
        "777",
        "--target",
        r"C:\Program Files\Easilith\easilith.exe",
        "--relaunch-settings",
    ]
    .into_iter()
    .map(OsString::from);
    let legacy =
        parse_apply_update_cli(legacy_args).expect("legacy v1 apply-update CLI must parse");
    assert_eq!(legacy.wait_pid, 777);
    assert_eq!(legacy.staged_exe, None);
    assert_eq!(legacy.expected_sha256, None);
    assert_eq!(
        legacy.target_exe,
        PathBuf::from(r"C:\Program Files\Easilith\easilith.exe")
    );
    assert!(legacy.relaunch_settings);
    assert!(!legacy.de_elevate_relaunch);

    // Partial v2 (--staged without --sha256) must be rejected.
    let missing_sha = [
        "--staged",
        r"C:\Temp\new.exe",
        "--target",
        r"C:\Program Files\Easilith\easilith.exe",
    ]
    .into_iter()
    .map(OsString::from);
    assert!(parse_apply_update_cli(missing_sha).is_none());

    // Malformed --sha256 must be rejected.
    let bad_sha = [
        "--staged",
        r"C:\Temp\new.exe",
        "--target",
        r"C:\Program Files\Easilith\easilith.exe",
        "--sha256",
        "not-a-valid-sha256",
    ]
    .into_iter()
    .map(OsString::from);
    assert!(parse_apply_update_cli(bad_sha).is_none());

    // Partial v2 (--sha256 without --staged) must be rejected.
    let missing_staged = [
        "--target",
        r"C:\Program Files\Easilith\easilith.exe",
        "--sha256",
        valid_sha,
    ]
    .into_iter()
    .map(OsString::from);
    assert!(parse_apply_update_cli(missing_staged).is_none());

    // Missing --target must be rejected.
    let missing_target = ["--wait-pid", "42"].into_iter().map(OsString::from);
    assert!(parse_apply_update_cli(missing_target).is_none());

    // Legacy self-staged path validator.
    assert!(is_legacy_staged_self(Path::new(
        r"C:\Users\Alice\AppData\Local\Easilith\updates\easilith_update_123_1700000000.exe"
    )));
    assert!(!is_legacy_staged_self(Path::new(
        r"C:\Program Files\Easilith\easilith.exe"
    )));
    assert!(!is_legacy_staged_self(Path::new(
        r"C:\Temp\easilith_update_123.exe"
    )));
}

#[test]
fn github_release_json_and_asset_selection() {
    let sample = r#"{
        "tag_name": "v0.2.0",
        "draft": false,
        "prerelease": false,
        "published_at": "2026-12-22T12:00:00Z",
        "html_url": "https://github.com/aidsoul/easilith/releases/tag/v0.2.0",
        "assets": [
            {
                "name": "source.zip",
                "size": 500000,
                "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/source.zip"
            },
            {
                "name": "Easilith-0.2.0-x64.exe",
                "size": 2500000,
                "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/Easilith-0.2.0-x64.exe"
            },
            {
                "name": "easilith.exe",
                "size": 2400000,
                "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe"
            },
            {
                "name": "easilith.exe.sha256",
                "size": 90,
                "browser_download_url": "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe.sha256"
            }
        ]
    }"#;
    let rel = parse_github_release_json(sample).expect("release JSON must parse");
    assert_eq!(rel.version, "0.2.0");
    assert_eq!(rel.exe_name, "easilith.exe");
    assert!(rel.sha256_url.is_some());

    let mismatched_assets = vec![
        ReleaseAsset {
            name: "easilith.exe".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/easilith.exe".into(),
            size: 2_400_000,
        },
        ReleaseAsset {
            name: "helper.exe".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/helper.exe".into(),
            size: 600_000,
        },
        ReleaseAsset {
            name: "helper.exe.sha256".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v0.2.0/helper.exe.sha256".into(),
            size: 90,
        },
    ];
    let (picked_exe, picked_sha) =
        select_release_assets(&mismatched_assets).expect("must select easilith.exe");
    assert_eq!(picked_exe.name, "easilith.exe");
    assert!(picked_sha.is_none());
}

#[test]
fn sha256_parser_supports_common_formats_and_bom() {
    let h = "a1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00";
    assert_eq!(
        parse_sha256_for_asset(&format!("{} *easilith.exe\n", h), "easilith.exe"),
        Some(h.to_string())
    );
    assert_eq!(
        parse_sha256_for_asset(&format!("SHA256 (Easilith-0.2.0.exe) = {}\n", h), "Easilith-0.2.0.exe"),
        Some(h.to_string())
    );
    assert_eq!(
        parse_sha256_for_asset(h, "anything.exe"),
        Some(h.to_string())
    );
    assert_eq!(
        parse_sha256_for_asset(&format!("\u{FEFF}{}  easilith.exe\r\n", h), "easilith.exe"),
        Some(h.to_string())
    );
    assert_eq!(
        parse_sha256_for_asset(&format!("{} *other.exe\n", h), "easilith.exe"),
        None
    );

    let mut utf16le_bom = vec![0xFFu8, 0xFE];
    for unit in format!("{} *easilith.exe\r\n", h).encode_utf16() {
        utf16le_bom.extend_from_slice(&unit.to_le_bytes());
    }
    let decoded = decode_checksum_text(&utf16le_bom).expect("UTF-16LE BOM must decode");
    assert_eq!(
        parse_sha256_for_asset(&decoded, "easilith.exe"),
        Some(h.to_string())
    );
}

#[test]
fn pe64_header_validation() {
    let mut pe = vec![0u8; 512];
    pe[0] = b'M';
    pe[1] = b'Z';
    pe[0x3C] = 0x80;
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe[0x84] = 0x64;
    pe[0x85] = 0x86;
    assert!(is_valid_pe64_bytes(&pe));
    assert!(!is_valid_pe64_bytes(b"<html>404</html>"));
    assert!(is_valid_zip_bytes(b"PK\x03\x04\x14\x00"));
    assert!(!is_valid_zip_bytes(b"MZ\x90\x00"));
}

#[test]
fn select_portable_zip_preferred_over_exe() {
    let assets = vec![
        ReleaseAsset {
            name: "easilith.exe".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/easilith.exe".into(),
            size: 3_000_000,
        },
        ReleaseAsset {
            name: "easilith.exe.sha256".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/easilith.exe.sha256".into(),
            size: 85,
        },
        ReleaseAsset {
            name: "Easilith-Portable-1.3.0.zip".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/Easilith-Portable-1.3.0.zip".into(),
            size: 2_500_000,
        },
        ReleaseAsset {
            name: "Easilith-Portable-1.3.0.zip.sha256".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.3.0/Easilith-Portable-1.3.0.zip.sha256".into(),
            size: 98,
        },
    ];

    let (port, port_sha) = select_release_assets(&assets).expect("must pick portable zip");
    assert_eq!(port.name, "Easilith-Portable-1.3.0.zip");
    assert_eq!(
        port_sha.map(|s| s.name.as_str()),
        Some("Easilith-Portable-1.3.0.zip.sha256")
    );
    assert!(is_portable_zip_asset_name("Easilith-Portable-1.3.0.zip"));
    assert!(!is_portable_zip_asset_name("source.zip"));

    let setup_only = vec![ReleaseAsset {
        name: "Easilith-Setup-1.4.0.exe".into(),
        download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.0/Easilith-Setup-1.4.0.exe".into(),
        size: 3_200_000,
    }];
    assert!(select_release_assets(&setup_only).is_none());
}

#[test]
fn select_installer_when_inno_installed_and_pe32_valid() {
    let mut pe32 = vec![0u8; 0x120];
    pe32[0] = b'M';
    pe32[1] = b'Z';
    pe32[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe32[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe32[0x84] = 0x4C;
    pe32[0x85] = 0x01; // I386 (Inno Setup 6 stub)
    assert!(is_valid_pe_bytes(&pe32));
    assert!(!is_valid_pe64_bytes(&pe32));

    let assets = vec![
        ReleaseAsset {
            name: "Easilith-Portable-1.4.1.zip".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Portable-1.4.1.zip".into(),
            size: 2_500_000,
        },
        ReleaseAsset {
            name: "Easilith-Portable-1.4.1.zip.sha256".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Portable-1.4.1.zip.sha256".into(),
            size: 98,
        },
        ReleaseAsset {
            name: "Easilith-Setup-1.4.1.exe".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Setup-1.4.1.exe".into(),
            size: 3_200_000,
        },
        ReleaseAsset {
            name: "Easilith-Setup-1.4.1.exe.sha256".into(),
            download_url: "https://github.com/aidsoul/easilith/releases/download/v1.4.1/Easilith-Setup-1.4.1.exe.sha256".into(),
            size: 95,
        },
    ];

    let (setup, setup_sha) =
        select_release_assets_for(&assets, true).expect("must pick setup exe for inno install");
    assert_eq!(setup.name, "Easilith-Setup-1.4.1.exe");
    assert_eq!(
        setup_sha.map(|s| s.name.as_str()),
        Some("Easilith-Setup-1.4.1.exe.sha256")
    );

    let (port, port_sha) =
        select_release_assets_for(&assets, false).expect("must pick portable zip");
    assert_eq!(port.name, "Easilith-Portable-1.4.1.zip");
    assert_eq!(
        port_sha.map(|s| s.name.as_str()),
        Some("Easilith-Portable-1.4.1.zip.sha256")
    );
}
