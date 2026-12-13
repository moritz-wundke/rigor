use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use extism::{CompiledPlugin, Manifest, Plugin, PluginBuilder, UserData, Val, ValType, Wasm};
use rigor_core::{CustomValidatorConfig, ValidationContext, ValidationIssue, Validator};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use crate::extract::language_from_context;
use crate::ValidatorInitError;

const CUSTOM_SECTION_NAME: &str = "rigor_rules_v1";

struct WasmCall {
    input_json: String,
    reply: oneshot::Sender<Result<(), Vec<ValidationIssue>>>,
}

enum WasmRuntime {
    Extism(mpsc::UnboundedSender<WasmCall>),
    Manifest(Arc<rigor_rule_vm_guest::RulePackManifest>),
}

/// Sandboxed WebAssembly validator host backed by `extism` / Wasmtime.
///
/// Pre-compiles a [`CompiledPlugin`] on a dedicated worker thread so `WasmValidator` is
/// `Send + Sync` with microsecond per-call instantiation and fresh isolated linear memory.
/// Manifest-only distilled `.wasm` packs (carrying a `rigor_rules_v1` custom section without
/// an exported `validate` function) are evaluated natively via
/// `rigor_rule_vm_guest::evaluate_manifest`.
pub struct WasmValidator {
    plugin_name: &'static str,
    runtime: WasmRuntime,
    plugin_config: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct WasmGuestOutput {
    #[serde(default = "default_true")]
    passed: bool,
    #[serde(default)]
    issues: Vec<WasmGuestIssue>,
}

#[derive(Debug, Deserialize)]
struct WasmGuestIssue {
    validator: Option<String>,
    rule_id: Option<String>,
    path: Option<String>,
    message: String,
    remediation_hint: Option<String>,
    #[serde(default)]
    fatal: bool,
}

const fn default_true() -> bool {
    true
}

impl WasmValidator {
    /// Loads and compiles a `.wasm` validator from disk using `[validators.<name>]` config.
    pub fn from_config(
        name: &str,
        wasm_path: &Path,
        base_dir: Option<&Path>,
        cfg: &CustomValidatorConfig,
    ) -> Result<Self, ValidatorInitError> {
        let resolved = if wasm_path.is_relative() {
            base_dir
                .map(|d| d.join(wasm_path))
                .unwrap_or_else(|| wasm_path.to_path_buf())
        } else {
            wasm_path.to_path_buf()
        };
        let wasm_bytes = std::fs::read(&resolved).map_err(|source| ValidatorInitError::Io {
            path: resolved,
            source,
        })?;
        Self::from_bytes(
            name,
            wasm_bytes,
            cfg.max_fuel,
            cfg.timeout_ms,
            cfg.config.clone(),
        )
    }

    /// Compiles a `.wasm` validator directly from raw WebAssembly bytes with strict fuel & timeout caps.
    pub fn from_bytes(
        name: &str,
        wasm_bytes: Vec<u8>,
        max_fuel: u64,
        timeout_ms: u64,
        plugin_config: serde_json::Value,
    ) -> Result<Self, ValidatorInitError> {
        let leaked_name: &'static str = Box::leak(name.to_string().into_boxed_str());
        let name_owned = name.to_string();

        // Extract optional `rigor_rules_v1` custom section up front for manifest-only distilled packs.
        let parsed_manifest = extract_custom_section_host(&wasm_bytes, CUSTOM_SECTION_NAME)
            .and_then(|bytes| {
                serde_json::from_slice::<rigor_rule_vm_guest::RulePackManifest>(&bytes).ok()
            });

        let (init_tx, init_rx) =
            std::sync::mpsc::sync_channel::<Result<bool, ValidatorInitError>>(1);
        let (call_tx, mut call_rx) = mpsc::unbounded_channel::<WasmCall>();

        std::thread::Builder::new()
            .name(format!("rigor-wasm-{name_owned}"))
            .spawn(move || {
                let compiled =
                    match compile_extism_plugin(&name_owned, wasm_bytes, max_fuel, timeout_ms) {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };

                let has_validate_export = Plugin::new_from_compiled(&compiled)
                    .map(|p| p.function_exists("validate"))
                    .unwrap_or(false);

                if !has_validate_export {
                    let _ = init_tx.send(Ok(false));
                    return;
                }

                let _ = init_tx.send(Ok(true));
                while let Some(call) = call_rx.blocking_recv() {
                    let res = execute_compiled(&compiled, leaked_name, &call.input_json);
                    let _ = call.reply.send(res);
                }
            })
            .map_err(|e| ValidatorInitError::Wasm {
                message: format!("failed to spawn wasm worker thread for `{name}`: {e}"),
            })?;

        let has_validate_export = init_rx.recv().map_err(|_| ValidatorInitError::Wasm {
            message: format!("wasm initialization thread exited unexpectedly for `{name}`"),
        })??;

        let runtime = if has_validate_export {
            WasmRuntime::Extism(call_tx)
        } else if let Some(manifest) = parsed_manifest {
            WasmRuntime::Manifest(Arc::new(manifest))
        } else {
            return Err(ValidatorInitError::Wasm {
                message: format!(
                    "wasm plugin `{name}` does not export `validate` and has no `{CUSTOM_SECTION_NAME}` rule manifest"
                ),
            });
        };

        Ok(Self {
            plugin_name: leaked_name,
            runtime,
            plugin_config,
        })
    }
}

fn compile_extism_plugin(
    name: &str,
    wasm_bytes: Vec<u8>,
    max_fuel: u64,
    timeout_ms: u64,
) -> Result<CompiledPlugin, ValidatorInitError> {
    let manifest_section = extract_custom_section_host(&wasm_bytes, CUSTOM_SECTION_NAME)
        .and_then(|bytes| String::from_utf8(bytes).ok());

    let mut manifest = Manifest::new([Wasm::data(wasm_bytes.clone())])
        .with_timeout(Duration::from_millis(timeout_ms.max(1)));
    if let Some(manifest_json) = manifest_section {
        manifest = manifest.with_config_key("rigor_manifest", manifest_json);
    }

    let host_bytes = Arc::new(wasm_bytes);
    let builder = PluginBuilder::new(manifest)
        .with_fuel_limit(max_fuel.max(1))
        .with_function(
            "rigor_get_own_wasm_bytes",
            [],
            [ValType::I64],
            UserData::new(host_bytes),
            |plugin, _inputs, outputs, ud| {
                let binding = ud.get()?;
                let bytes = binding
                    .lock()
                    .map_err(|_| extism::Error::msg("host bytes lock poisoned"))?;
                let mem = plugin.memory_new(bytes.as_slice())?;
                outputs[0] = Val::I64(mem.offset() as i64);
                Ok(())
            },
        );

    builder.compile().map_err(|e| ValidatorInitError::Wasm {
        message: format!("failed to compile wasm plugin `{name}`: {e}"),
    })
}

fn execute_compiled(
    compiled: &CompiledPlugin,
    plugin_name: &'static str,
    input_json: &str,
) -> Result<(), Vec<ValidationIssue>> {
    let mut plugin = Plugin::new_from_compiled(compiled).map_err(|e| {
        vec![ValidationIssue::new(
            plugin_name,
            None,
            format!("Wasm plugin instantiation error: {e}"),
            true,
        )]
    })?;

    let raw_out = plugin
        .call::<&str, String>("validate", input_json)
        .map_err(|e| {
            vec![ValidationIssue::new(
                plugin_name,
                None,
                format!("Wasm validator execution failed (fuel/timeout/trap): {e}"),
                true,
            )]
        })?;

    let parsed: WasmGuestOutput = serde_json::from_str(&raw_out).map_err(|e| {
        vec![ValidationIssue::new(
            plugin_name,
            None,
            format!("Invalid JSON output from Wasm validator: {e}"),
            true,
        )]
    })?;

    if parsed.passed && parsed.issues.is_empty() {
        return Ok(());
    }

    if parsed.issues.is_empty() {
        return Err(vec![ValidationIssue::new(
            plugin_name,
            None,
            "Wasm validator rejected output without details".to_string(),
            true,
        )]);
    }

    let issues = parsed
        .issues
        .into_iter()
        .map(|issue| {
            let validator = issue
                .validator
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| plugin_name.to_string());
            let mut out = ValidationIssue::new(validator, issue.path, issue.message, issue.fatal);
            if let Some(rule_id) = issue.rule_id.filter(|r| !r.trim().is_empty()) {
                out = out.with_rule_id(rule_id);
            }
            if let Some(hint) = issue.remediation_hint.filter(|h| !h.trim().is_empty()) {
                out = out.with_remediation_hint(hint);
            }
            out
        })
        .collect();

    Err(issues)
}

#[async_trait]
impl Validator for WasmValidator {
    fn name(&self) -> &'static str {
        self.plugin_name
    }

    async fn validate(&self, ctx: &ValidationContext) -> Result<(), Vec<ValidationIssue>> {
        match &self.runtime {
            WasmRuntime::Manifest(manifest) => {
                let manifest = Arc::clone(manifest);
                let plugin_name = self.plugin_name;
                let input = rigor_rule_vm_guest::GuestValidationInput {
                    candidate: ctx.candidate.clone(),
                    file_path: ctx
                        .file_path
                        .as_deref()
                        .and_then(|p| p.to_str())
                        .map(str::to_string),
                    language: language_from_context(ctx),
                    config: self.plugin_config.clone(),
                };
                let guest_out = tokio::task::spawn_blocking(move || {
                    rigor_rule_vm_guest::evaluate_manifest(&manifest, &input)
                })
                .await
                .map_err(|err| {
                    vec![ValidationIssue::new(
                        plugin_name,
                        None,
                        format!("manifest rule-vm task failed: {err}"),
                        true,
                    )]
                })?;

                if guest_out.passed && guest_out.issues.is_empty() {
                    return Ok(());
                }
                let issues = guest_out
                    .issues
                    .into_iter()
                    .map(|issue| {
                        let validator = if issue.validator.trim().is_empty() {
                            plugin_name.to_string()
                        } else {
                            issue.validator
                        };
                        let mut out =
                            ValidationIssue::new(validator, issue.path, issue.message, issue.fatal);
                        if let Some(rule_id) = issue.rule_id.filter(|r| !r.trim().is_empty()) {
                            out = out.with_rule_id(rule_id);
                        }
                        if let Some(hint) = issue.remediation_hint.filter(|h| !h.trim().is_empty())
                        {
                            out = out.with_remediation_hint(hint);
                        }
                        out
                    })
                    .collect();
                Err(issues)
            }
            WasmRuntime::Extism(tx) => {
                let input_payload = json!({
                    "candidate": ctx.candidate,
                    "file_path": ctx.file_path.as_deref().and_then(|p| p.to_str()),
                    "language": language_from_context(ctx),
                    "config": self.plugin_config,
                });
                let input_json = serde_json::to_string(&input_payload).map_err(|e| {
                    vec![ValidationIssue::new(
                        self.plugin_name,
                        None,
                        format!("failed to serialize wasm validator input: {e}"),
                        true,
                    )]
                })?;

                let (reply_tx, reply_rx) = oneshot::channel();
                tx.send(WasmCall {
                    input_json,
                    reply: reply_tx,
                })
                .map_err(|_| {
                    vec![ValidationIssue::new(
                        self.plugin_name,
                        None,
                        "Wasm validator worker channel closed".to_string(),
                        true,
                    )]
                })?;

                reply_rx.await.map_err(|_| {
                    vec![ValidationIssue::new(
                        self.plugin_name,
                        None,
                        "Wasm validator worker dropped reply".to_string(),
                        true,
                    )]
                })?
            }
        }
    }
}

/// Extracts a named W3C WebAssembly Custom Section (`id = 0x00`) payload from raw `.wasm` bytes.
pub fn extract_custom_section_host(wasm_bytes: &[u8], target_name: &str) -> Option<Vec<u8>> {
    if wasm_bytes.len() < 8 || &wasm_bytes[..8] != b"\0asm\x01\0\0\0" {
        return None;
    }

    let mut pos = 8usize;
    while pos < wasm_bytes.len() {
        let section_id = wasm_bytes[pos];
        pos += 1;
        let (section_len, next_pos) = read_leb128_u32(wasm_bytes, pos)?;
        pos = next_pos;
        let end = pos.checked_add(section_len as usize)?;
        if end > wasm_bytes.len() {
            return None;
        }

        if section_id == 0 {
            let section_data = &wasm_bytes[pos..end];
            let (name_len, name_start) = read_leb128_u32(section_data, 0)?;
            let name_end = name_start.checked_add(name_len as usize)?;
            if name_end <= section_data.len() {
                let name = std::str::from_utf8(&section_data[name_start..name_end]).ok()?;
                if name == target_name {
                    return Some(section_data[name_end..].to_vec());
                }
            }
        }
        pos = end;
    }
    None
}

fn read_leb128_u32(bytes: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut result: u32 = 0;
    let mut shift: u32 = 0;
    let mut idx = start;

    loop {
        let byte = *bytes.get(idx)?;
        idx += 1;
        let low = u32::from(byte & 0x7F);
        if shift >= 32 || (shift == 28 && low > 0x0F) {
            return None;
        }
        result |= low << shift;
        if byte & 0x80 == 0 {
            return Some((result, idx));
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_wat(src: &str) -> Vec<u8> {
        wat::parse_str(src).expect("valid WAT test module")
    }

    fn append_custom_section(wasm: &[u8], name: &str, payload: &[u8]) -> Vec<u8> {
        let mut name_buf = Vec::new();
        encode_leb128_u32(name.len() as u32, &mut name_buf);
        name_buf.extend_from_slice(name.as_bytes());
        let total_len = (name_buf.len() + payload.len()) as u32;

        let mut out = wasm.to_vec();
        out.push(0x00);
        encode_leb128_u32(total_len, &mut out);
        out.extend_from_slice(&name_buf);
        out.extend_from_slice(payload);
        out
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

    // Minimal Extism guest in WAT: copies static JSON payload into Extism host memory via output_set.
    fn make_static_json_guest(json_resp: &str) -> Vec<u8> {
        let escaped: String = json_resp.bytes().map(|b| format!("\\{b:02x}")).collect();
        let len = json_resp.len();
        let wat_src = format!(
            r#"(module
                (import "extism:host/env" "alloc" (func $alloc (param i64) (result i64)))
                (import "extism:host/env" "store_u8" (func $store_u8 (param i64 i32)))
                (import "extism:host/env" "output_set" (func $output_set (param i64 i64)))
                (memory 1)
                (export "memory" (memory 0))
                (data (i32.const 0) "{escaped}")
                (func (export "validate") (result i32)
                    (local $off i64)
                    (local $i i32)
                    (local.set $off (call $alloc (i64.const {len})))
                    (local.set $i (i32.const 0))
                    (loop $copy
                        (if (i32.lt_u (local.get $i) (i32.const {len}))
                            (then
                                (call $store_u8
                                    (i64.add (local.get $off) (i64.extend_i32_u (local.get $i)))
                                    (i32.load8_u (local.get $i)))
                                (local.set $i (i32.add (local.get $i) (i32.const 1)))
                                (br $copy))))
                    (call $output_set (local.get $off) (i64.const {len}))
                    (i32.const 0)))"#
        );
        compile_wat(&wat_src)
    }

    #[tokio::test]
    async fn wasm_validator_accepts_pass_and_surfaces_structured_issues() {
        let pass_wasm = make_static_json_guest(r#"{"passed":true,"issues":[]}"#);
        let pass_validator =
            WasmValidator::from_bytes("custom_pass", pass_wasm, 1_000_000, 500, json!({})).unwrap();
        let ctx = ValidationContext {
            candidate: "fn ok() {}".to_string(),
            ..Default::default()
        };
        assert!(pass_validator.validate(&ctx).await.is_ok());

        let fail_wasm = make_static_json_guest(
            r#"{"passed":false,"issues":[{"validator":"custom_fail","rule_id":"NO_TODO","path":"src/lib.rs:3","message":"TODO disallowed","remediation_hint":"Implement handler","fatal":true}]}"#,
        );
        let fail_validator =
            WasmValidator::from_bytes("custom_fail", fail_wasm, 1_000_000, 500, json!({})).unwrap();
        let issues = fail_validator.validate(&ctx).await.unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].validator, "custom_fail");
        assert_eq!(issues[0].rule_id.as_deref(), Some("NO_TODO"));
        assert_eq!(issues[0].path.as_deref(), Some("src/lib.rs:3"));
        assert_eq!(issues[0].message, "TODO disallowed");
        assert_eq!(
            issues[0].remediation_hint.as_deref(),
            Some("Implement handler")
        );
        assert!(issues[0].fatal);
    }

    #[tokio::test]
    async fn wasm_validator_terminates_infinite_loop_via_fuel_cap() {
        let loop_wat = r#"
            (module
                (memory 1)
                (export "memory" (memory 0))
                (func (export "validate") (result i32)
                    (loop $inf
                        (br $inf))
                    (i32.const 0)))
        "#;
        let loop_wasm = compile_wat(loop_wat);
        let validator =
            WasmValidator::from_bytes("loop_guard", loop_wasm, 10_000, 500, json!({})).unwrap();
        let ctx = ValidationContext {
            candidate: "test".to_string(),
            ..Default::default()
        };
        let issues = validator.validate(&ctx).await.unwrap_err();
        assert_eq!(issues.len(), 1);
        assert!(issues[0].fatal);
        assert!(
            issues[0].message.contains("fuel")
                || issues[0]
                    .message
                    .contains("Wasm validator execution failed"),
            "unexpected message: {}",
            issues[0].message
        );
    }

    #[tokio::test]
    async fn custom_section_extractor_and_manifest_only_distilled_pack_execute() {
        let base = compile_wat("(module (memory 1) (export \"memory\" (memory 0)))");
        let manifest = br#"{"pack_name":"distilled","pack_version":"0.1.0","rules":[{"id":"NO_PANIC","path_glob":"*.rs","evaluator":{"kind":"contains_deny","needle":"panic!()"},"message":"Avoid panic!()","remediation_hint":"Return Result","fatal":false}]}"#;
        let bundled = append_custom_section(&base, CUSTOM_SECTION_NAME, manifest);

        let extracted = extract_custom_section_host(&bundled, CUSTOM_SECTION_NAME).unwrap();
        assert_eq!(extracted, manifest);
        assert!(extract_custom_section_host(&bundled, "missing_section").is_none());

        // Manifest-only distilled pack executes cleanly without requiring a compiled validate export.
        let validator =
            WasmValidator::from_bytes("distilled", bundled, 1_000_000, 500, json!({})).unwrap();
        let bad_ctx = ValidationContext {
            candidate: "pub fn f() { panic!(); }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        let issues = validator.validate(&bad_ctx).await.unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].rule_id.as_deref(), Some("NO_PANIC"));
        assert_eq!(issues[0].remediation_hint.as_deref(), Some("Return Result"));

        let ok_ctx = ValidationContext {
            candidate: "pub fn f() -> i32 { 1 }".to_string(),
            file_path: Some(std::path::PathBuf::from("src/lib.rs")),
            ..Default::default()
        };
        assert!(validator.validate(&ok_ctx).await.is_ok());

        // A bare Wasm module with neither `validate` export nor `rigor_rules_v1` manifest errors cleanly.
        assert!(WasmValidator::from_bytes("empty", base, 1_000_000, 500, json!({})).is_err());
    }
}
