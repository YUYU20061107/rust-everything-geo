//! gis-kernel — an agent-native GIS kernel in Rust.
//!
//! Layers (design summary §1): L0 pinned RustGIS crates (`rustgis-data`,
//! `rustgis-geom`, terrio-crs via data) -> L1 operator adapter over
//! `rustgis-analysis` ToolSpecs -> L2 kernel (handles, plans, permits,
//! evidence envelopes, verify gates) -> L3 the 5-tool surface
//! (inspect/plan/eval/verify/export) driven over stdio JSON-RPC.

pub mod crs_table;
pub mod error;
pub mod geomutil;
pub mod kernel;
pub mod ops;
pub mod pipe;
pub mod raster;
pub mod raster_verify;
pub mod testdata;
pub mod verify;

use serde::Serialize;

/// One LossCode entry in an evidence envelope (design summary §4.2): stable code,
/// kind, human text and the remediation action from the upstream registry.
#[derive(Clone, Debug, Serialize)]
pub struct LossEntry {
    pub code: String,
    pub kind: String,
    pub text: String,
    pub action: String,
}

/// The five tool names of the L3 surface.
pub const TOOLS: [&str; 5] = ["inspect", "plan", "eval", "verify", "export"];

/// Raw JSON Schema text for a tool, from the schemas/ directory.
pub fn tool_schema(name: &str) -> Option<serde_json::Value> {
    let text = match name {
        "inspect" => include_str!("../schemas/inspect.json"),
        "plan" => include_str!("../schemas/plan.json"),
        "eval" => include_str!("../schemas/eval.json"),
        "verify" => include_str!("../schemas/verify.json"),
        "export" => include_str!("../schemas/export.json"),
        _ => return None,
    };
    serde_json::from_str(text).ok()
}

/// The tools/list payload (name + one-line description + schema per tool).
pub fn tools_list() -> serde_json::Value {
    let descs = [
        ("inspect", "Read a dataset summary by path or ds_ handle; registers a handle."),
        ("plan", "Freeze a Geo-Pipe plan; returns effects and whether a permit is required."),
        ("eval", "Execute a frozen plan (or a read-only pipe directly); returns an evidence envelope."),
        ("verify", "Run verify gates on a handle; raster handles are judged by the crs/nodata/resample/extent gates."),
        ("export", "Write a handle to gpkg|fgb|geojson (vector) or geotiff (raster) under a one-time permit, with loss list."),
    ];
    let tools: Vec<serde_json::Value> = descs
        .iter()
        .map(|(name, desc)| {
            serde_json::json!({"name": name, "description": desc, "inputSchema": tool_schema(name)})
        })
        .collect();
    serde_json::json!({"tools": tools})
}

/// Approximate token count of a JSON value: minified length / 4, rounded up
/// (the usual ~4 chars/token heuristic for JSON under o200k-style BPE;
/// stated as an approximation wherever the number is reported).
pub fn approx_tokens(v: &serde_json::Value) -> usize {
    let s = serde_json::to_string(v).unwrap_or_default();
    s.len().div_ceil(4)
}
