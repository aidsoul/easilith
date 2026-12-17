include!("src/icon.rs");

fn build_ico_file(sizes: &[u32]) -> Vec<u8> {
    let payloads: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&s| (s, build_dib_icon_payload(s)))
        .collect();

    let header_bytes = 6 + payloads.len() * 16;
    let total_payload_bytes: usize = payloads.iter().map(|(_, p)| p.len()).sum();
    let mut ico = Vec::with_capacity(header_bytes + total_payload_bytes);

    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (ICO)
    ico.extend_from_slice(&(payloads.len() as u16).to_le_bytes()); // idCount

    // ICONDIRENTRY table (16 bytes each)
    let mut offset = header_bytes as u32;
    for (size, payload) in &payloads {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim); // bWidth
        ico.push(dim); // bHeight
        ico.push(0); // bColorCount
        ico.push(0); // bReserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        ico.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        ico.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // dwBytesInRes
        ico.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += payload.len() as u32;
    }

    for (_, payload) in payloads {
        ico.extend_from_slice(&payload);
    }

    ico
}

const APP_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="0.1.0.0" processorArchitecture="*" name="Easilith" type="win32"/>
  <description>Easilith</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let out_dir =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
        let ico_bytes = build_ico_file(&[16, 20, 24, 32, 40, 48, 64, 128, 256]);
        let ico_hash = fnv1a_64(&ico_bytes);
        let ico_name = format!("easilith_{:016x}.ico", ico_hash);
        let ico_path = out_dir.join(&ico_name);

        // Remove stale generated icon/resource artifacts so `rc.exe` / linker always embeds the latest icon.
        if let Ok(entries) = std::fs::read_dir(&out_dir) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                if let Some(name) = file_name.to_str() {
                    if (name.starts_with("easilith")
                        && name.ends_with(".ico")
                        && name != ico_name.as_str())
                        || matches!(name, "resource.rc" | "resource.res" | "resource.lib")
                    {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }

        std::fs::write(&ico_path, ico_bytes).expect("Failed to write generated .ico file");

        let ico_path_str = ico_path
            .to_str()
            .expect("Valid UTF-8 OUT_DIR path")
            .replace('\\', "/");

        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id(&ico_path_str, "1");
        res.set_manifest(APP_MANIFEST);
        res.set_language(0x0409);
        res.set("ProductName", "Easilith");
        res.set("FileDescription", "Easilith");
        res.set("InternalName", "Easilith");
        res.set("OriginalFilename", "easilith.exe");
        res.compile()
            .expect("Failed to compile Windows icon & manifest resources");
    }
}
