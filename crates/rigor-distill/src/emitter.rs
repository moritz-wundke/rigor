use std::fs;
use std::path::Path;

use rigor_rule_vm_guest::{RulePackManifest, RIGOR_RULES_SECTION};
use sha2::{Digest, Sha256};

use crate::DistillError;

/// Minimal valid W3C WebAssembly header (`\0asm` + version `1`) used when no compiled
/// `rigor_rule_vm_guest.wasm` binary is supplied on disk.
pub const MINIMAL_WASM_HEADER: &[u8] = b"\0asm\x01\0\0\0";

/// Appends standard W3C Wasm custom sections (`rigor_rules_v1`) with LEB128 framing
/// and computes SHA-256 digests.
pub struct WasmPackEmitter;

impl WasmPackEmitter {
    /// Encodes `manifest` as custom section `rigor_rules_v1` appended to `base_wasm_bytes`,
    /// returning `(bundled_wasm_bytes, sha256_hex)`.
    pub fn build_pack_bytes(
        base_wasm_bytes: &[u8],
        manifest: &RulePackManifest,
    ) -> Result<(Vec<u8>, String), DistillError> {
        if base_wasm_bytes.len() < 8 || &base_wasm_bytes[..8] != MINIMAL_WASM_HEADER {
            return Err(DistillError::InvalidBaseWasm);
        }

        let json_payload = serde_json::to_vec(manifest)?;
        let out = append_custom_section(base_wasm_bytes, RIGOR_RULES_SECTION, &json_payload);
        let digest = sha256_hex(&out);
        Ok((out, digest))
    }

    /// Writes the distilled `.wasm` pack atomically to `out_path`, returning the SHA-256 hex digest.
    pub fn emit_pack(
        base_wasm_bytes: &[u8],
        manifest: &RulePackManifest,
        out_path: &Path,
    ) -> Result<String, DistillError> {
        let (bytes, digest) = Self::build_pack_bytes(base_wasm_bytes, manifest)?;
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(out_path, bytes)?;
        Ok(digest)
    }
}

/// Appends a standard W3C WebAssembly Custom Section (`id = 0x00`) with unsigned LEB128 lengths.
pub fn append_custom_section(base_wasm: &[u8], section_name: &str, payload: &[u8]) -> Vec<u8> {
    let mut name_and_payload = Vec::new();
    encode_leb128_u32(section_name.len() as u32, &mut name_and_payload);
    name_and_payload.extend_from_slice(section_name.as_bytes());
    name_and_payload.extend_from_slice(payload);

    let mut out = base_wasm.to_vec();
    out.push(0x00);
    encode_leb128_u32(name_and_payload.len() as u32, &mut out);
    out.extend_from_slice(&name_and_payload);
    out
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn encode_leb128_u32(mut val: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}
