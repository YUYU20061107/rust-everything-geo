//! Structured kernel errors: stable codes, the gate/layer that failed, a
//! machine-readable detail and an actionable fix hint (design summary §4.3).

use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct KError {
    pub code: String,
    pub gate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<usize>,
    pub detail: String,
    pub fix_hint: String,
}

impl KError {
    pub fn new(code: &str, gate: &str, detail: impl Into<String>, fix_hint: impl Into<String>) -> Self {
        KError { code: code.into(), gate: gate.into(), stage: None, detail: detail.into(), fix_hint: fix_hint.into() }
    }
    pub fn at_stage(mut self, stage: usize) -> Self {
        self.stage = Some(stage);
        self
    }
    /// The design summary §4.3 failure shape as a tool result value.
    pub fn to_result(&self, partial_evidence: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "ok": false,
            "error": self,
            "partial_evidence": partial_evidence,
        })
    }
}

pub type KResult<T> = Result<T, KError>;

pub fn schema_err(detail: impl Into<String>) -> KError {
    KError::new("SCHEMA_INVALID", "schema", detail, "fix the arguments to match the tool JSON Schema; do not retry unchanged")
}

pub fn selector_not_found(kind: &str, name: &str) -> KError {
    KError::new(
        "SELECTOR_NOT_FOUND",
        "selector",
        format!("{kind} '{name}' does not exist"),
        format!("call inspect and pick an existing {kind} name; index-based selection is not supported"),
    )
}

pub fn selector_ambiguous(kind: &str, name: &str, count: usize) -> KError {
    KError::new(
        "SELECTOR_AMBIGUOUS",
        "selector",
        format!("{kind} '{name}' matches {count} entries; ambiguous names are an explicit error, never a guess"),
        format!("rename the duplicate {kind} in the source data, then re-inspect"),
    )
}
