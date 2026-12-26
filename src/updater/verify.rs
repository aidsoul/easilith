use super::apply::StagedKind;
use super::{MAX_EXE_BYTES, MIN_EXE_BYTES};
use crate::ui_common::to_wide;
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::path::Path;

// ============================================================================
// Native Windows BCrypt SHA-256 Hasher
// ============================================================================

pub(super) struct Sha256Hasher {
    #[cfg(windows)]
    alg: *mut c_void,
    #[cfg(windows)]
    hash: *mut c_void,
}

#[cfg(windows)]
mod bcrypt_ffi {
    use std::ffi::c_void;

    #[link(name = "bcrypt")]
    extern "system" {
        pub fn BCryptOpenAlgorithmProvider(
            ph_algorithm: *mut *mut c_void,
            psz_alg_id: *const u16,
            psz_implementation: *const u16,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptCloseAlgorithmProvider(h_algorithm: *mut c_void, dw_flags: u32) -> i32;
        pub fn BCryptCreateHash(
            h_algorithm: *mut c_void,
            ph_hash: *mut *mut c_void,
            pb_hash_object: *mut u8,
            cb_hash_object: u32,
            pb_secret: *const u8,
            cb_secret: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptHashData(
            h_hash: *mut c_void,
            pb_input: *const u8,
            cb_input: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptFinishHash(
            h_hash: *mut c_void,
            pb_output: *mut u8,
            cb_output: u32,
            dw_flags: u32,
        ) -> i32;
        pub fn BCryptDestroyHash(h_hash: *mut c_void) -> i32;
    }
}

impl Sha256Hasher {
    pub(super) fn new() -> Result<Self, String> {
        #[cfg(windows)]
        {
            let alg_id = to_wide("SHA256");
            let mut alg: *mut c_void = std::ptr::null_mut();
            let status = unsafe {
                bcrypt_ffi::BCryptOpenAlgorithmProvider(
                    &mut alg,
                    alg_id.as_ptr(),
                    std::ptr::null(),
                    0,
                )
            };
            if status < 0 || alg.is_null() {
                return Err("Не удалось инициализировать провайдер SHA-256 (BCrypt).".into());
            }
            let mut hash: *mut c_void = std::ptr::null_mut();
            let h_status = unsafe {
                bcrypt_ffi::BCryptCreateHash(
                    alg,
                    &mut hash,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    0,
                    0,
                )
            };
            if h_status < 0 || hash.is_null() {
                unsafe {
                    let _ = bcrypt_ffi::BCryptCloseAlgorithmProvider(alg, 0);
                }
                return Err("Не удалось создать контекст SHA-256 (BCrypt).".into());
            }
            Ok(Self { alg, hash })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }

    pub(super) fn update(&mut self, data: &[u8]) -> Result<(), String> {
        #[cfg(windows)]
        {
            if data.is_empty() {
                return Ok(());
            }
            let len = u32::try_from(data.len())
                .map_err(|_| "Слишком большой блок данных для вычисления SHA-256.".to_string())?;
            let status = unsafe {
                bcrypt_ffi::BCryptHashData(self.hash, data.as_ptr(), len, 0)
            };
            if status < 0 {
                return Err("Ошибка вычисления SHA-256.".into());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = data;
            Ok(())
        }
    }

    pub(super) fn finish_hex(self) -> Result<String, String> {
        #[cfg(windows)]
        {
            let mut digest = [0u8; 32];
            let status = unsafe {
                bcrypt_ffi::BCryptFinishHash(
                    self.hash,
                    digest.as_mut_ptr(),
                    digest.len() as u32,
                    0,
                )
            };
            if status < 0 {
                return Err("Не удалось завершить вычисление SHA-256.".into());
            }
            let mut hex = String::with_capacity(64);
            const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
            for b in digest {
                hex.push(HEX_CHARS[(b >> 4) as usize] as char);
                hex.push(HEX_CHARS[(b & 0x0F) as usize] as char);
            }
            Ok(hex)
        }
        #[cfg(not(windows))]
        {
            Err("BCrypt SHA-256 доступен только в Windows.".into())
        }
    }
}

impl Drop for Sha256Hasher {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if !self.hash.is_null() {
                let _ = bcrypt_ffi::BCryptDestroyHash(self.hash);
                self.hash = std::ptr::null_mut();
            }
            if !self.alg.is_null() {
                let _ = bcrypt_ffi::BCryptCloseAlgorithmProvider(self.alg, 0);
                self.alg = std::ptr::null_mut();
            }
        }
    }
}

// ============================================================================
// PE64 Validation, Semver, Asset Selection, Checksum & Minimal JSON Parser
// ============================================================================

fn parse_pe_machine(header: &[u8]) -> Option<u16> {
    if header.len() < 0x100 || header[0] != b'M' || header[1] != b'Z' {
        return None;
    }
    let lfanew = u32::from_le_bytes([header[0x3C], header[0x3D], header[0x3E], header[0x3F]]) as usize;
    if lfanew < 0x40 || lfanew.saturating_add(6) > header.len() {
        return None;
    }
    if &header[lfanew..lfanew + 4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([header[lfanew + 4], header[lfanew + 5]]))
}

pub(crate) fn is_valid_pe64_bytes(header: &[u8]) -> bool {
    parse_pe_machine(header) == Some(0x8664) // IMAGE_FILE_MACHINE_AMD64
}

pub(crate) fn is_valid_pe_bytes(header: &[u8]) -> bool {
    // Accept AMD64 (0x8664) and x86/I386 (0x014C, used by Inno Setup 6 stubs).
    matches!(parse_pe_machine(header), Some(0x8664 | 0x014C))
}

pub(crate) fn is_valid_zip_bytes(header: &[u8]) -> bool {
    header.len() >= 4 && header[..4] == [0x50, 0x4B, 0x03, 0x04]
}

pub(crate) fn is_portable_zip_asset_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("easilith") && lower.contains("portable") && lower.ends_with(".zip")
}

pub(crate) fn is_installer_asset_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("easilith")
        && lower.ends_with(".exe")
        && (lower.contains("setup") || lower.contains("installer"))
}

pub(super) fn verify_staged_file_header(path: &Path, kind: StagedKind) -> Result<bool, String> {
    let mut file = File::open(path)
        .map_err(|e| format!("Не удалось открыть файл для проверки заголовка: {}", e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Не удалось прочитать размер файла: {}", e))?;
    if meta.len() < MIN_EXE_BYTES || meta.len() > MAX_EXE_BYTES {
        return Ok(false);
    }
    let mut header = vec![0u8; 4096];
    let n = file
        .read(&mut header)
        .map_err(|e| format!("Ошибка чтения заголовка файла: {}", e))?;
    header.truncate(n);
    Ok(match kind {
        StagedKind::RawExe => is_valid_pe64_bytes(&header),
        StagedKind::InstallerExe => is_valid_pe_bytes(&header),
        StagedKind::PortableZip => is_valid_zip_bytes(&header),
    })
}


pub(crate) fn decode_checksum_text(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .map(|s| s.to_string())
            .map_err(|_| "Файл контрольной суммы .sha256 повреждён.".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if rest.len() % 2 != 0 {
            return Err("Файл контрольной суммы .sha256 (UTF-16LE) повреждён.".into());
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units)
            .map_err(|_| "Файл контрольной суммы .sha256 (UTF-16LE) повреждён.".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        if rest.len() % 2 != 0 {
            return Err("Файл контрольной суммы .sha256 (UTF-16BE) повреждён.".into());
        }
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units)
            .map_err(|_| "Файл контрольной суммы .sha256 (UTF-16BE) повреждён.".to_string());
    }
    std::str::from_utf8(bytes)
        .map(|s| s.to_string())
        .map_err(|_| "Файл контрольной суммы .sha256 повреждён.".to_string())
}

pub(crate) fn parse_sha256_for_asset(content: &str, exe_name: &str) -> Option<String> {
    let target_lower = exe_name.trim().to_ascii_lowercase();
    let mut standalone_hashes: Vec<String> = Vec::new();
    let mut non_empty_lines = 0usize;

    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;

        // Format 1: `SHA256 (easilith.exe) = <64-hex>`
        if let Some((left, right)) = line.split_once('=') {
            let hex = right.trim();
            if is_hex_sha256(hex) {
                if let (Some(open_idx), Some(close_idx)) = (left.find('('), left.rfind(')')) {
                    if close_idx > open_idx + 1 {
                        let inside = left[open_idx + 1..close_idx].trim();
                        let clean_name = inside
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if clean_name == target_lower {
                            return Some(hex.to_ascii_lowercase());
                        }
                    }
                }
            }
        }

        // Format 2: `<64-hex> *easilith.exe` or `<64-hex>  easilith.exe` or `<64-hex>`
        let mut tokens = line.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };
        if is_hex_sha256(first) {
            if let Some(file_tok) = tokens.next() {
                let clean_name = file_tok
                    .trim_start_matches('*')
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if clean_name == target_lower {
                    return Some(first.to_ascii_lowercase());
                }
            } else {
                standalone_hashes.push(first.to_ascii_lowercase());
            }
        }
    }

    if non_empty_lines == 1 && standalone_hashes.len() == 1 {
        return standalone_hashes.into_iter().next();
    }
    None
}

#[inline]
pub(super) fn is_hex_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

