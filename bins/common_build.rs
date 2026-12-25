include!("../src/icon.rs");

fn build_png_icon_payload(kind: AppIconKind, size: u32) -> Vec<u8> {
    let s = size.max(1);
    let rgba = render_rgba_for(kind, s);
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, s, s);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Best);
        let mut writer = encoder
            .write_header()
            .expect("Failed to write PNG header for icon");
        writer
            .write_image_data(&rgba)
            .expect("Failed to encode PNG icon frame");
    }
    out
}

fn build_ico_file(kind: AppIconKind, sizes: &[u32]) -> Vec<u8> {
    let payloads: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&s| {
            let data = if s >= 40 {
                build_png_icon_payload(kind, s)
            } else {
                build_dib_icon_payload_for(kind, s)
            };
            (s, data)
        })
        .collect();

    let header_bytes = 6 + payloads.len() * 16;
    let total_payload_bytes: usize = payloads.iter().map(|(_, p)| p.len()).sum();
    let mut ico = Vec::with_capacity(header_bytes + total_payload_bytes);

    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(payloads.len() as u16).to_le_bytes());

    let mut offset = header_bytes as u32;
    for (size, payload) in &payloads {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += payload.len() as u32;
    }

    for (_, payload) in payloads {
        ico.extend_from_slice(&payload);
    }

    ico
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn build_manifest(identity_name: &str, description: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.4.1.0" processorArchitecture="*" name="{identity_name}" type="win32"/>
  <description>{description}</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

#[allow(dead_code)]
fn compile_exe_resources(
    file_prefix: &str,
    identity_name: &str,
    manifest_description: &str,
    file_description: &str,
    internal_name: &str,
    original_filename: &str,
    icons: &[(AppIconKind, &str, &str)],
) {
    println!("cargo:rerun-if-changed=../../src/icon.rs");
    println!("cargo:rerun-if-changed=../common_build.rs");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    let out_dir =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    const FULL_SIZES: &[u32] = &[16, 20, 24, 32, 40, 48, 64, 128, 256];

    let mut generated: Vec<(String, String, Vec<u8>)> = Vec::with_capacity(icons.len());
    for &(kind, tag, res_id) in icons {
        let ico_bytes = build_ico_file(kind, FULL_SIZES);
        let ico_hash = fnv1a_64(&ico_bytes);
        let ico_name = format!("{}_{}_{:016x}.ico", file_prefix, tag, ico_hash);
        generated.push((res_id.to_string(), ico_name, ico_bytes));
    }

    if let Ok(entries) = std::fs::read_dir(&out_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            if let Some(name) = file_name.to_str() {
                let is_current_ico = generated.iter().any(|(_, cur, _)| cur == name);
                if (name.starts_with(file_prefix) && name.ends_with(".ico") && !is_current_ico)
                    || matches!(name, "resource.rc" | "resource.res" | "resource.lib")
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    let mut res = winresource::WindowsResource::new();
    let mut icon_rc = String::new();
    for (res_id, ico_name, ico_bytes) in &generated {
        let ico_path = out_dir.join(ico_name);
        std::fs::write(&ico_path, ico_bytes).expect("Failed to write generated .ico file");
        let ico_path_str = ico_path
            .to_str()
            .expect("Valid UTF-8 OUT_DIR path")
            .replace('\\', "/");
        icon_rc.push_str(&format!("{res_id} ICON \"{ico_path_str}\"\n"));
    }
    res.append_rc_content(&icon_rc);

    let manifest = build_manifest(identity_name, manifest_description);
    res.set_manifest(&manifest);
    res.set_language(0x0419);
    res.set("ProductName", "Easilith");
    res.set("FileDescription", file_description);
    res.set("CompanyName", "AidSoul");
    res.set("LegalCopyright", "Copyright (C) 2026 AidSoul");
    res.set("InternalName", internal_name);
    res.set("OriginalFilename", original_filename);
    res.compile()
        .expect("Failed to compile Windows icon & manifest resources");
}
