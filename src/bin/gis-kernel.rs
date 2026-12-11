//! gis-kernel server: newline-delimited JSON-RPC over stdio.
//!
//! Methods:
//!   tools/list     -> the 5-tool surface with JSON Schemas
//!   tools/call     -> {name, arguments} -> tool result (failures are
//!                     result values with ok:false, per design summary §4.3)
//!   review/approve -> {plan_id} | {export:{handle,to}} -> one-time permit
//!                     (the reviewer channel; not an agent tool)
//!   kernel/audit   -> the policy audit log
//!   kernel/ping    -> {ok:true}
//!
//! Envelope files are written to $GIS_KERNEL_ENVELOPE_DIR or ./envelopes.

use gis_kernel::kernel::Kernel;
use serde_json::{json, Value as Json};
use std::io::{BufRead, Write};

fn main() {
    let mut kernel = Kernel::new();
    if let Ok(dir) = std::env::var("GIS_KERNEL_ENVELOPE_DIR") {
        kernel.envelope_dir = std::path::PathBuf::from(dir);
    }
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let req: Json = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let resp = json!({"id": null, "error": {"code": "PARSE_ERROR", "detail": e.to_string()}});
                writeln!(stdout, "{resp}").ok();
                stdout.flush().ok();
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Json::Null);
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = match method {
            "tools/list" => gis_kernel::tools_list(),
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                kernel.call_tool(name, &args)
            }
            "review/approve" => kernel.review_approve(&params),
            "kernel/audit" => json!({"events": kernel.audit_log()}),
            "kernel/ping" => json!({"ok": true}),
            other => json!({"ok": false, "error": {"code": "METHOD_NOT_FOUND", "detail": format!("unknown method '{other}'")}}),
        };
        let resp = json!({"id": id, "result": result});
        writeln!(stdout, "{resp}").ok();
        stdout.flush().ok();
    }
}
