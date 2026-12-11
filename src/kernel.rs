//! L2 kernel + L3 tool surface (design summary §1/§2/§7): opaque generational
//! handles, frozen plans, one-time permits, evidence envelopes, and the
//! five tools. All tool methods return JSON values and never panic;
//! failures use the design summary §4.3 shape (`ok:false` + structured error).

use crate::error::{schema_err, selector_ambiguous, selector_not_found, KError};
use crate::geomutil;
use crate::pipe::{parse as parse_pipe, Pipe, Stage};
use crate::raster::{RasterData, Transformer as CrsTransformer};
use crate::raster_verify;
use crate::verify;
use crate::LossEntry;
use rustgis_data::Dataset;
use serde_json::{json, Value as Json};
use std::collections::HashMap;
use std::path::PathBuf;

struct Entry {
    ds: Dataset,
    source: String,
    fingerprint: String,
    declared_epsg: Option<u16>,
    loss: Vec<LossEntry>,
    messages: Vec<String>,
}

/// A registered raster dataset. Rasters live in their own registry
/// because the upstream vector `Dataset` cannot hold them; handles share
/// the same `ds_<instance>_<gen>` space and generation counter.
struct REntry {
    r: RasterData,
    source: String,
    fingerprint: String,
    declared_epsg: Option<u16>,
}

struct Plan {
    pipe: Pipe,
    inputs: HashMap<String, String>,
    effects: Vec<String>,
    permit_required: bool,
}

struct Permit {
    plan_id: Option<String>,
    export: Option<(String, String)>, // (handle, to)
    used: bool,
}

/// Result of a successful file write (export tool / pipe export stage).
pub struct Written {
    pub summary: Json,
    pub loss: Vec<LossEntry>,
}

pub struct Kernel {
    instance: u64,
    gen: u64,
    plan_seq: u64,
    permit_seq: u64,
    datasets: HashMap<String, Entry>,
    rasters: HashMap<String, REntry>,
    plans: HashMap<String, Plan>,
    permits: HashMap<String, Permit>,
    audit: Vec<Json>,
    pub envelope_dir: PathBuf,
}

/// CRS three-state from the conformance table (design summary §5.2): the table
/// is the single source — inspect, plan warnings, the proj-fallback decision
/// and strict gating all read it. Codes absent from the table have not
/// been through the conformance set and are honestly `unverified`.
fn crs_state(epsg: u16) -> &'static str {
    crate::crs_table::CRS_TABLE
        .iter()
        .find(|(code, _, _)| *code == epsg)
        .map(|(_, state, _)| *state)
        .unwrap_or("unverified")
}

/// Band-role gate (design summary §4.1, band-order): a band whose name carries a
/// known spectral role must not be bound to a different role in a pipe
/// (the classic B04/B08 swap). Unknown names are not role-checked.
fn check_band_role(band: &str, assigned: &str) -> Result<(), KError> {
    if let Some(role) = crate::raster::band_role(band) {
        if role != assigned {
            return Err(KError::new(
                "BAND_ORDER",
                "extent",
                format!("band '{band}' is a '{role}' band by name, but the pipe binds it to the '{assigned}' role"),
                "swap the band: selectors so each role gets the band its name declares",
            ));
        }
    }
    Ok(())
}

/// The measured forward error (metres vs PROJ) recorded by the
/// conformance set, for plan warnings on `declared` codes.
fn crs_measured_err(epsg: u16) -> Option<f64> {
    crate::crs_table::CRS_TABLE
        .iter()
        .find(|(code, _, _)| *code == epsg)
        .map(|(_, _, err)| *err)
        .filter(|e| *e >= 0.0)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Default for Kernel {
    fn default() -> Self {
        Self::new()
    }
}

impl Kernel {
    pub fn new() -> Self {
        Kernel {
            instance: u64::from(std::process::id()),
            gen: 0,
            plan_seq: 0,
            permit_seq: 0,
            datasets: HashMap::new(),
            rasters: HashMap::new(),
            plans: HashMap::new(),
            permits: HashMap::new(),
            audit: Vec::new(),
            envelope_dir: PathBuf::from("envelopes"),
        }
    }

    pub fn dataset_count(&self) -> usize {
        self.datasets.len() + self.rasters.len()
    }

    fn register_raster(&mut self, r: RasterData, source: String, declared_epsg: Option<u16>) -> String {
        self.gen += 1;
        let handle = format!("ds_{}_{}", self.instance, self.gen);
        let fingerprint = r.fingerprint();
        self.rasters.insert(handle.clone(), REntry { r, source, fingerprint, declared_epsg });
        handle
    }

    fn raster_entry(&self, handle: &str) -> Result<&REntry, KError> {
        if let Some(e) = self.rasters.get(handle) {
            return Ok(e);
        }
        // Distinguish stale from never-known, same rule as vector handles.
        let stale = handle
            .strip_prefix(&format!("ds_{}_", self.instance))
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if stale {
            Err(KError::new(
                "STALE_HANDLE",
                "handle",
                format!("handle {handle} belongs to an older generation and is no longer live"),
                "re-inspect the source to obtain a fresh handle",
            ))
        } else {
            Err(KError::new(
                "HANDLE_NOT_FOUND",
                "handle",
                format!("no live raster dataset for handle {handle}"),
                "call inspect on a raster file path to register a dataset first",
            ))
        }
    }

    /// EPSG of a live handle of either kind.
    fn epsg_of(&self, handle: &str) -> Option<u16> {
        if let Some(e) = self.datasets.get(handle) {
            return Some(e.ds.coord_crs().epsg());
        }
        self.rasters.get(handle).map(|e| e.r.epsg)
    }

    fn handle_exists(&self, handle: &str) -> bool {
        self.datasets.contains_key(handle) || self.rasters.contains_key(handle)
    }

    pub fn audit_log(&self) -> &[Json] {
        &self.audit
    }

    fn audit(&mut self, event: &str, detail: Json) {
        self.audit.push(json!({"ts": now_secs(), "event": event, "detail": detail}));
    }

    fn register(&mut self, ds: Dataset, source: String, declared_epsg: Option<u16>, loss: Vec<LossEntry>, messages: Vec<String>) -> String {
        self.gen += 1;
        let handle = format!("ds_{}_{}", self.instance, self.gen);
        let fingerprint = geomutil::fingerprint(&ds);
        self.datasets.insert(
            handle.clone(),
            Entry { ds, source, fingerprint, declared_epsg, loss, messages },
        );
        handle
    }

    fn entry(&self, handle: &str) -> Result<&Entry, KError> {
        if let Some(e) = self.datasets.get(handle) {
            return Ok(e);
        }
        // A well-formed handle of this instance that we no longer hold is stale.
        let stale = handle
            .strip_prefix(&format!("ds_{}_", self.instance))
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
        if stale {
            Err(KError::new(
                "STALE_HANDLE",
                "handle",
                format!("handle {handle} belongs to an older generation and is no longer live"),
                "re-inspect the source to obtain a fresh handle",
            ))
        } else {
            Err(KError::new(
                "HANDLE_NOT_FOUND",
                "handle",
                format!("no live dataset for handle {handle}"),
                "call inspect on a file path to register a dataset first",
            ))
        }
    }

    fn summary(&self, handle: &str, e: &Entry, full: bool) -> Json {
        let ds = &e.ds;
        let epsg = ds.coord_crs().epsg();
        let bbox = if ds.features.is_empty() {
            Json::Null
        } else {
            let ext = ds.extent();
            json!([ext.min_x, ext.min_y, ext.max_x, ext.max_y])
        };
        let mut out = json!({
            "ok": true,
            "handle": handle,
            "name": ds.name,
            "kind": if ds.geometry_type == rustgis_data::GeometryType::None { "table" } else { "vector" },
            "geometry_type": ds.geometry_type.label(),
            "crs": {"epsg": epsg, "label": ds.coord_crs().label(), "state": crs_state(epsg)},
            "bbox": bbox,
            "feature_count": ds.features.len(),
            "fields": ds.fields.iter().map(|f| json!({"name": f.name, "type": f.ty.label()})).collect::<Vec<_>>(),
            "loss": e.loss,
            "fingerprint": e.fingerprint,
            "source": e.source,
        });
        if full {
            let preview: Vec<Json> = ds
                .features
                .rows()
                .take(3)
                .map(|r| json!(r.values().map(|v| v.to_file_text()).collect::<Vec<_>>()))
                .collect();
            out["values_preview"] = json!(preview);
            out["messages"] = json!(e.messages);
        }
        out
    }

    fn summary_raster(&self, handle: &str, e: &REntry, full: bool) -> Json {
        let r = &e.r;
        let mut out = json!({
            "ok": true,
            "handle": handle,
            "name": r.name,
            "kind": "raster",
            "data_kind": r.data_kind,
            "data_type": r.data_type,
            "crs": {"epsg": r.epsg, "state": crs_state(r.epsg)},
            "bbox": r.bbox(),
            "size": [r.width, r.height],
            "resolution": [r.transform.pixel_width, r.transform.pixel_height],
            "nodata": r.nodata,
            "bands": r.bands.iter().enumerate().map(|(i, b)| {
                let s = r.masked_stats(i);
                json!({"name": b.name, "role": crate::raster::band_role(&b.name),
                        "nodata_fraction": r.nodata_fraction(i),
                        "stats": {"count": s.count, "mean": s.mean, "min": s.min, "max": s.max}})
            }).collect::<Vec<_>>(),
            "loss": [],
            "fingerprint": e.fingerprint,
            "source": e.source,
        });
        if full {
            out["last_resample"] = json!(r.last_resample);
        }
        out
    }

    /// Resolve a field by semantic name: not found and ambiguous are both
    /// explicit errors (design summary §3.2); guessing by position is forbidden.
    pub fn resolve_field(ds: &Dataset, name: &str) -> Result<usize, KError> {
        let hits: Vec<usize> = ds
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.name.eq_ignore_ascii_case(name))
            .map(|(i, _)| i)
            .collect();
        match hits.len() {
            0 => Err(selector_not_found("field", name)),
            1 => Ok(hits[0]),
            n => Err(selector_ambiguous("field", name, n)),
        }
    }

    // ------------------------------ inspect ------------------------------

    pub fn tool_inspect(&mut self, args: &Json) -> Json {
        match self.inspect_inner(args) {
            Ok(v) => v,
            Err(e) => e.to_result(json!({})),
        }
    }

    fn inspect_inner(&mut self, args: &Json) -> Result<Json, KError> {
        let source = args
            .get("source")
            .and_then(|v| v.as_str())
            .ok_or_else(|| schema_err("inspect requires a string 'source'"))?;
        let full = args.get("detail").and_then(|v| v.as_str()) == Some("full");
        let expect = args.get("expect_epsg").and_then(|v| v.as_u64()).map(|v| v as u16);
        let data_kind = args.get("data_kind").and_then(|v| v.as_str()).map(str::to_string);
        if let Some(kind) = &data_kind {
            if !["continuous", "categorical"].contains(&kind.as_str()) {
                return Err(schema_err("inspect 'data_kind' must be continuous|categorical"));
            }
        }
        if let Ok(e) = self.raster_entry(source) {
            if let Some(exp) = expect {
                if exp != e.r.epsg {
                    return Err(KError::new(
                        "CRS_MISMATCH",
                        "crs",
                        format!("handle {source} holds EPSG:{}, declared EPSG:{exp}", e.r.epsg),
                        "fix the declared CRS or reproject the data before use",
                    ));
                }
            }
            return Ok(self.summary_raster(source, e, full));
        }
        let lower = source.to_ascii_lowercase();
        if lower.ends_with(".tif") || lower.ends_with(".tiff") {
            let mut r = crate::raster::read_raster_file(std::path::Path::new(source))?;
            if let Some(kind) = &data_kind {
                r.data_kind = kind.clone();
            }
            if let Some(exp) = expect {
                if exp != r.epsg {
                    return Err(KError::new(
                        "CRS_MISMATCH",
                        "crs",
                        format!("'{source}' holds EPSG:{}, declared EPSG:{exp}; the dataset was NOT registered", r.epsg),
                        "fix the declared CRS in the source file or drop expect_epsg if the declaration was wrong",
                    ));
                }
            }
            let handle = self.register_raster(r, source.to_string(), expect);
            let e = self.raster_entry(&handle)?;
            return Ok(self.summary_raster(&handle, e, full));
        }
        if let Ok(e) = self.entry(source) {
            if let Some(exp) = expect {
                let got = e.ds.coord_crs().epsg();
                if exp != got {
                    return Err(KError::new(
                        "CRS_MISMATCH",
                        "crs",
                        format!("handle {source} holds EPSG:{got}, declared EPSG:{exp}"),
                        "fix the declared CRS or reproject the data before use",
                    ));
                }
            }
            return Ok(self.summary(source, e, full));
        }
        let (ds, report) = rustgis_data::io::read_path(std::path::Path::new(source)).map_err(|e| {
            KError::new("READ_FAILED", "inspect", format!("cannot read '{source}': {e}"), "check the path and format, then retry")
        })?;
        let epsg = ds.coord_crs().epsg();
        if let Some(exp) = expect {
            if exp != epsg {
                return Err(KError::new(
                    "CRS_MISMATCH",
                    "crs",
                    format!("'{source}' holds EPSG:{epsg}, declared EPSG:{exp}; the dataset was NOT registered"),
                    "fix the declared CRS in the source file or drop expect_epsg if the declaration was wrong",
                ));
            }
        }
        let mut loss = Vec::new();
        let mut messages = Vec::new();
        for note in report.messages.iter() {
            match &note.loss {
                Some(code) => loss.push(LossEntry {
                    code: code.spec().id.to_string(),
                    kind: format!("{:?}", code.spec().kind).to_lowercase(),
                    text: note.text.clone(),
                    action: code.spec().action.to_string(),
                }),
                None => messages.push(note.text.clone()),
            }
        }
        if report.skipped > 0 {
            messages.push(format!("{} feature(s) skipped by the reader", report.skipped));
        }
        let handle = self.register(ds, source.to_string(), expect, loss, messages);
        let e = self.entry(&handle)?;
        Ok(self.summary(&handle, e, full))
    }

    // ------------------------------- plan --------------------------------

    pub fn tool_plan(&mut self, args: &Json) -> Json {
        match self.plan_inner(args) {
            Ok(v) => v,
            Err(e) => e.to_result(json!({})),
        }
    }

    fn plan_inner(&mut self, args: &Json) -> Result<Json, KError> {
        let pipe_text = args
            .get("pipe")
            .and_then(|v| v.as_str())
            .ok_or_else(|| schema_err("plan requires a string 'pipe'"))?;
        let inputs = parse_inputs(args)?;
        let pipe = parse_pipe(pipe_text)?;
        self.check_pipe_refs(&pipe, &inputs)?;
        let mut warnings = Vec::new();
        let mut epsgs: Vec<u16> = Vec::new();
        for (name, handle) in &inputs {
            let epsg = match self.epsg_of(handle) {
                Some(e) => e,
                None => {
                    // Produce the proper stale/not-found error.
                    let _ = self.entry(handle)?;
                    unreachable!("epsg_of and entry disagree");
                }
            };
            epsgs.push(epsg);
            let state = crs_state(epsg);
            if state != "verified" {
                warnings.push(format!("crs:{name} ({handle}) state={state}, not verified"));
            }
            if state == "declared" {
                if let Some(err) = crs_measured_err(epsg) {
                    warnings.push(format!(
                        "crs:{name} EPSG:{epsg} is 'declared': measured forward error vs PROJ is {err:.4} m (conformance set)"
                    ));
                }
            }
        }
        if epsgs.len() > 1 && epsgs.iter().any(|&e| e != epsgs[0]) {
            warnings.push(format!(
                "crs: inputs mix EPSG codes {:?}; eval will fail the crs gate",
                epsgs
            ));
        }
        let mut effects = pipe.effects();
        // Proj fallback (design summary §5.3/§7.1): a reproject stage whose source or target CRS
        // is unverified by the conformance set leaves the process (proj
        // fallback) — that is an external-process effect and needs a
        // permit, exactly like a file write.
        if let Some(fb) = self.pipe_fallback_target(&pipe, &inputs) {
            warnings.push(format!(
                "crs: reproject to EPSG:{fb} involves an unverified CRS; eval will use the proj fallback channel (design summary §5.3) and the envelope will record fallback-proj"
            ));
            let eff = "process:external:crs-fallback-proj".to_string();
            if !effects.contains(&eff) {
                effects.push(eff);
            }
        }
        let permit_required = !effects.is_empty();
        self.plan_seq += 1;
        let plan_id = format!("pl_{}", self.plan_seq);
        let stages: Vec<&str> = pipe.stages.iter().map(|s| s.verb()).collect();
        self.plans.insert(plan_id.clone(), Plan { pipe, inputs, effects: effects.clone(), permit_required });
        Ok(json!({
            "ok": true,
            "plan_id": plan_id,
            "effects": effects,
            "permit_required": permit_required,
            "warnings": warnings,
            "stages": stages,
        }))
    }

    /// The reproject target (or source) that would force the proj
    /// fallback: any reproject stage whose input CRS (the load input, or
    /// the previous reproject's target) or target CRS is `unverified`.
    fn pipe_fallback_target(&self, pipe: &Pipe, inputs: &HashMap<String, String>) -> Option<u16> {
        let mut cur_epsg: Option<u16> = None;
        for stage in &pipe.stages {
            match stage {
                Stage::Load { input } => {
                    cur_epsg = inputs.get(input).and_then(|h| self.epsg_of(h));
                }
                Stage::Reproject { epsg, .. } => {
                    if let Some(src) = cur_epsg {
                        if crs_state(src) == "unverified" {
                            return Some(src);
                        }
                    }
                    if crs_state(*epsg) == "unverified" {
                        return Some(*epsg);
                    }
                    cur_epsg = Some(*epsg);
                }
                _ => {}
            }
        }
        None
    }

    fn check_pipe_refs(&self, pipe: &Pipe, inputs: &HashMap<String, String>) -> Result<(), KError> {
        for stage in &pipe.stages {
            match stage {
                Stage::Load { input } => {
                    let handle = inputs
                        .get(input)
                        .ok_or_else(|| selector_not_found("input", input))?;
                    if !self.handle_exists(handle) {
                        // Surface the canonical stale/not-found error.
                        let _ = self.entry(handle)?;
                        unreachable!("handle_exists and entry disagree");
                    }
                }
                Stage::Clip { rhs, .. } | Stage::Intersect { rhs, .. } => {
                    self.named_entry(inputs, rhs)?;
                }
                Stage::SpatialJoin { rhs, agg, .. } => {
                    let e = self.named_entry(inputs, rhs)?;
                    if let Some((field, _)) = agg {
                        Self::resolve_field(&e.ds, field)?;
                    }
                }
                Stage::Ndvi { nir, red, .. } => {
                    // Early band/role validation when the load input is a
                    // raster (eval re-checks authoritatively).
                    if let Some(Stage::Load { input }) = pipe.stages.first() {
                        if let Some(handle) = inputs.get(input) {
                            if let Ok(re) = self.raster_entry(handle) {
                                let ni = re.r.band_index(nir)?;
                                let ri = re.r.band_index(red)?;
                                let _ = (ni, ri);
                                check_band_role(nir, "nir")?;
                                check_band_role(red, "red")?;
                            }
                        }
                    }
                }
                Stage::ZonalStats { zones, field, .. } => {
                    let e = self.named_entry(inputs, zones)?;
                    Self::resolve_field(&e.ds, field)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn named_entry<'a>(&'a self, inputs: &HashMap<String, String>, name: &str) -> Result<&'a Entry, KError> {
        let handle = inputs
            .get(name)
            .ok_or_else(|| selector_not_found("input", name))?;
        self.entry(handle)
    }

    // --------------------------- review/approve ---------------------------

    /// The reviewer channel (NOT one of the 5 agent tools): a human or a
    /// pre-authorized rule approves a frozen plan / a standalone export and
    /// receives the one-time permit. Mirrors the RustGIS policy Review card.
    pub fn review_approve(&mut self, args: &Json) -> Json {
        if let Some(plan_id) = args.get("plan_id").and_then(|v| v.as_str()) {
            let Some(plan) = self.plans.get(plan_id) else {
                return KError::new("PLAN_NOT_FOUND", "policy", format!("no frozen plan {plan_id}"), "submit the pipe via plan first")
                    .to_result(json!({}));
            };
            if !plan.permit_required {
                return json!({"ok": true, "permit": null, "note": "plan has no write effects; no permit needed"});
            }
            self.permit_seq += 1;
            let permit = format!("pm_{}", self.permit_seq);
            self.permits.insert(permit.clone(), Permit { plan_id: Some(plan_id.to_string()), export: None, used: false });
            self.audit("permit_issued", json!({"permit": permit, "plan_id": plan_id}));
            return json!({"ok": true, "permit": permit, "plan_id": plan_id});
        }
        if let Some(exp) = args.get("export") {
            let (Some(handle), Some(to)) = (
                exp.get("handle").and_then(|v| v.as_str()),
                exp.get("to").and_then(|v| v.as_str()),
            ) else {
                return schema_err("review/approve export requires {handle, to}").to_result(json!({}));
            };
            if !self.handle_exists(handle) {
                if let Err(e) = self.entry(handle) {
                    return e.to_result(json!({}));
                }
            }
            self.permit_seq += 1;
            let permit = format!("pm_{}", self.permit_seq);
            self.permits.insert(
                permit.clone(),
                Permit { plan_id: None, export: Some((handle.to_string(), to.to_string())), used: false },
            );
            self.audit("permit_issued", json!({"permit": permit, "export": {"handle": handle, "to": to}}));
            return json!({"ok": true, "permit": permit, "export": {"handle": handle, "to": to}});
        }
        schema_err("review/approve requires 'plan_id' or 'export'").to_result(json!({}))
    }

    // ------------------------------- eval --------------------------------

    pub fn tool_eval(&mut self, args: &Json) -> Json {
        match self.eval_inner(args) {
            Ok(v) => v,
            Err((e, partial)) => e.to_result(partial),
        }
    }

    fn eval_inner(&mut self, args: &Json) -> Result<Json, (KError, Json)> {
        let wrap = |e: KError| (e, json!({}));
        // Proj fallback: strict mode turns the automatic proj fallback into a manual
        // release — an unverified-CRS reproject then needs the plan permit.
        let strict = args.get("strict").and_then(|v| v.as_bool()).unwrap_or(false);
        // Resolve the pipe + inputs + plan context.
        let (pipe, inputs, plan_id): (Pipe, HashMap<String, String>, Option<String>) =
            if let Some(pid) = args.get("plan_id").and_then(|v| v.as_str()) {
                let plan = self.plans.get(pid).ok_or_else(|| {
                    wrap(KError::new("PLAN_NOT_FOUND", "policy", format!("no frozen plan {pid}"), "submit the pipe via plan first"))
                })?;
                (plan.pipe.clone(), plan.inputs.clone(), Some(pid.to_string()))
            } else if let Some(pipe_text) = args.get("pipe").and_then(|v| v.as_str()) {
                let inputs = parse_inputs(args).map_err(wrap)?;
                let pipe = parse_pipe(pipe_text).map_err(wrap)?;
                let effects = pipe.effects();
                if !effects.is_empty() {
                    self.audit("permit_missing", json!({"effects": effects, "via": "direct pipe"}));
                    return Err(wrap(KError::new(
                        "PERMIT_REQUIRED",
                        "policy",
                        format!("direct pipe has write effects {effects:?}; write effects are never executed without a frozen plan and a one-time permit"),
                        "submit the pipe via plan, then review/approve, then eval with plan_id + permit",
                    )));
                }
                (pipe, inputs, None)
            } else {
                return Err(wrap(schema_err("eval requires 'plan_id' or 'pipe'")));
            };
        self.check_pipe_refs(&pipe, &inputs).map_err(wrap)?;
        let permit_required = plan_id
            .as_ref()
            .and_then(|pid| self.plans.get(pid))
            .is_some_and(|p| p.permit_required);
        let permit = args.get("permit").and_then(|v| v.as_str()).map(str::to_string);
        // A permit is demanded up front when the plan has an export stage
        // or a proj-fallback effect (strict-mode manual release).
        let needs_permit_upfront = pipe.has_export() || self.pipe_fallback_target(&pipe, &inputs).is_some();
        if permit_required && needs_permit_upfront {
            match &permit {
                None => {
                    self.audit("permit_missing", json!({"plan_id": plan_id}));
                    return Err(wrap(KError::new(
                        "PERMIT_REQUIRED",
                        "policy",
                        "plan requires a permit for its write effects, but eval carried none".to_string(),
                        "obtain a one-time permit via review/approve and pass it as 'permit'",
                    )));
                }
                Some(p) => {
                    // Validate now; consumption happens at the export stage.
                    self.check_permit_for_plan(p, plan_id.as_deref()).map_err(wrap)?;
                }
            }
        }
        self.execute(&pipe, &inputs, plan_id.as_deref(), permit.as_deref(), strict)
    }

    fn check_permit_for_plan(&self, permit_id: &str, plan_id: Option<&str>) -> Result<(), KError> {
        let p = self.permits.get(permit_id).ok_or_else(|| {
            KError::new("PERMIT_INVALID", "policy", format!("permit {permit_id} does not exist"), "obtain a permit via review/approve")
        })?;
        if p.used {
            return Err(KError::new(
                "PERMIT_USED",
                "policy",
                format!("permit {permit_id} was already consumed; permits are one-time"),
                "request a fresh permit via review/approve",
            ));
        }
        if p.plan_id.as_deref() != plan_id {
            return Err(KError::new(
                "PERMIT_INVALID",
                "policy",
                format!("permit {permit_id} is not bound to this plan"),
                "request a permit for this plan via review/approve",
            ));
        }
        Ok(())
    }

    fn consume_permit(&mut self, permit_id: &str) {
        if let Some(p) = self.permits.get_mut(permit_id) {
            p.used = true;
        }
        self.audit("permit_consumed", json!({"permit": permit_id}));
    }

    #[allow(clippy::too_many_arguments)]
    fn execute(
        &mut self,
        pipe: &Pipe,
        inputs: &HashMap<String, String>,
        plan_id: Option<&str>,
        permit: Option<&str>,
        strict: bool,
    ) -> Result<Json, (KError, Json)> {
        // Working set: clones of the bound input datasets (vector and
        // raster registries share the handle space). On any failure the
        // whole working set is dropped and nothing is registered — that
        // is the transactional rollback (design summary §3.4).
        let mut bound_v: HashMap<String, Dataset> = HashMap::new();
        let mut bound_r: HashMap<String, RasterData> = HashMap::new();
        let mut input_meta: Vec<Json> = Vec::new();
        for (name, handle) in inputs {
            if let Ok(e) = self.entry(handle) {
                bound_v.insert(name.clone(), e.ds.clone());
                input_meta.push(json!({
                    "name": name, "handle": handle, "fingerprint": e.fingerprint,
                    "crs_state": crs_state(e.ds.coord_crs().epsg()),
                }));
            } else if let Ok(e) = self.raster_entry(handle) {
                bound_r.insert(name.clone(), e.r.clone());
                input_meta.push(json!({
                    "name": name, "handle": handle, "fingerprint": e.fingerprint,
                    "crs_state": crs_state(e.r.epsg), "kind": "raster",
                }));
            } else {
                let e = match self.entry(handle) {
                    Err(e) => e,
                    Ok(_) => unreachable!("entry and raster_entry disagree"),
                };
                return Err((e, json!({})));
            }
        }

        enum Cur {
            V(Dataset),
            R(RasterData),
        }
        let mut current: Option<Cur> = None;
        let mut records: Vec<Json> = Vec::new();
        let mut losses: Vec<LossEntry> = Vec::new();
        let mut passed_gates: Vec<String> = Vec::new();
        let mut capabilities: Vec<Json> = Vec::new();
        let mut export_result: Option<Json> = None;

        let fail = |e: KError, records: &Vec<Json>| -> (KError, Json) {
            (e, json!({"completed_stages": records, "inputs": input_meta}))
        };
        let kind_err = |verb: &str, want_raster: bool| {
            KError::new(
                "KIND_MISMATCH",
                "eval",
                format!(
                    "stage '{verb}' needs a {} current dataset, but the pipe's current dataset is the other kind",
                    if want_raster { "raster" } else { "vector" }
                ),
                "check the pipe: raster stages (reproject/ndvi/zonal_stats) need a raster load, vector stages a vector load",
            )
        };

        for (idx, stage) in pipe.stages.iter().enumerate() {
            match stage {
                Stage::Load { input } => {
                    if let Some(ds) = bound_v.get(input).cloned() {
                        // Input gates: a dataset that is already invalid must not
                        // flow silently into the operators.
                        let rep = verify::run_gates(&ds, Some(&["crs".into(), "topology".into()]), None);
                        if !rep.ok() {
                            let mut e = rep.first_error().unwrap_or_else(|| {
                                KError::new("VERIFY_FAILED", "verify", "input failed verification", "fix the input data")
                            });
                            e.stage = Some(idx);
                            return Err(fail(e, &records));
                        }
                        passed_gates.extend(rep.passed.iter().cloned());
                        current = Some(Cur::V(ds));
                    } else if let Some(r) = bound_r.get(input).cloned() {
                        // Raster input gates: CRS declared and the nodata
                        // claim consistent before anything flows downstream.
                        let g = raster_verify::gate_raster_crs(&r, None);
                        if g.status != "passed" {
                            return Err(fail(
                                KError::new(g.code.as_deref().unwrap_or("CRS_UNDECLARED"), "crs", g.detail, "declare the raster CRS in the source file")
                                    .at_stage(idx),
                                &records,
                            ));
                        }
                        let g = raster_verify::gate_nodata(&r);
                        if g.status != "passed" {
                            return Err(fail(
                                KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "fix the raster's statistics or nodata declaration")
                                    .at_stage(idx),
                                &records,
                            ));
                        }
                        passed_gates.push("crs".to_string());
                        passed_gates.push("nodata".to_string());
                        current = Some(Cur::R(r));
                    } else {
                        return Err(fail(selector_not_found("input", input), &records));
                    }
                    records.push(json!({"i": idx, "op": "load", "params": {"input": input}}));
                }
                Stage::Buffer { dist_m, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::V(ds)) => ds,
                        Some(Cur::R(_)) => return Err(fail(kind_err("buffer", false).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("buffer without a current dataset"), &records)),
                    };
                    let in_area = geomutil::dataset_area_m2(&cur);
                    let out = crate::ops::buffer(&cur, *dist_m).map_err(|e| fail(e.at_stage(idx), &records))?;
                    losses.extend(out.losses.iter().cloned());
                    let rule = if *dist_m >= 0.0 { verify::AreaRule::Grow } else { verify::AreaRule::Shrink };
                    let gates = self.check_output(&out.ds, &cur, None, rule, in_area, None)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    passed_gates.extend(gates);
                    capabilities.push(json!({"what": "op:buffer", "state": "verified"}));
                    records.push(json!({"i": idx, "op": "buffer",
                        "params": {"distance_m": dist_m, "as": as_name},
                        "path": out.path.as_ref().map(|p| p.envelope_json()),
                        "workplane": if cur.coord_crs().is_geographic() { "geodesic" } else { "plane(own-crs)" }}));
                    current = Some(Cur::V(out.ds));
                }
                Stage::Clip { rhs, as_name } => {
                    match current.take() {
                        Some(Cur::V(cur)) => {
                            let rhs_ds = bound_v.get(rhs).cloned().ok_or_else(|| fail(selector_not_found("input", rhs), &records))?;
                            verify::check_pair_crs(&cur, &rhs_ds, "clip").map_err(|e| fail(e.at_stage(idx), &records))?;
                            let in_area = geomutil::dataset_area_m2(&cur);
                            let rhs_area = geomutil::dataset_area_m2(&rhs_ds);
                            let out = crate::ops::clip(&cur, &rhs_ds).map_err(|e| fail(e.at_stage(idx), &records))?;
                            losses.extend(out.losses.iter().cloned());
                            let gates = self
                                .check_output(&out.ds, &cur, Some(&rhs_ds), verify::AreaRule::Shrink, in_area, rhs_area)
                                .map_err(|e| fail(e.at_stage(idx), &records))?;
                            passed_gates.extend(gates);
                            capabilities.push(json!({"what": "op:clip", "state": "verified"}));
                            records.push(json!({"i": idx, "op": "clip",
                                "params": {"rhs": rhs, "as": as_name},
                                "path": out.path.as_ref().map(|p| p.envelope_json()),
                                "workplane": if cur.coord_crs().is_geographic() { "analysis-plane(web-mercator)" } else { "plane(own-crs)" }}));
                            current = Some(Cur::V(out.ds));
                        }
                        Some(Cur::R(cur)) => {
                            // Raster clip = mask by the rhs polygons (grid
                            // unchanged). The mask polygons must already be
                            // in the raster's CRS — mixing CRSs here is the
                            // silent-wrong-answer the crs gate exists for.
                            let rhs_ds = bound_v.get(rhs).cloned().ok_or_else(|| fail(selector_not_found("input", rhs), &records))?;
                            let rhs_epsg = rhs_ds.coord_crs().epsg();
                            if rhs_epsg != cur.epsg {
                                return Err(fail(
                                    KError::new(
                                        "CRS_MISMATCH",
                                        "crs",
                                        format!("clip mask is in EPSG:{rhs_epsg} but the raster is in EPSG:{}; refusing to mask across CRSs", cur.epsg),
                                        "reproject the mask or the raster so both share one CRS",
                                    )
                                    .at_stage(idx),
                                    &records,
                                ));
                            }
                            let mut parts: Vec<Vec<Vec<(f64, f64)>>> = Vec::new();
                            for row in rhs_ds.features.rows() {
                                if let Some(g) = row.geometry() {
                                    parts.extend(Self::polygon_parts(g));
                                }
                            }
                            let in_names: Vec<String> = cur.bands.iter().map(|b| b.name.clone()).collect();
                            let in_bbox = cur.bbox();
                            let out = crate::raster::clip_mask(&cur, &parts);
                            let g = raster_verify::gate_nodata(&out);
                            if g.status != "passed" {
                                return Err(fail(KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "the clip mask produced inconsistent statistics").at_stage(idx), &records));
                            }
                            let g = raster_verify::gate_extent(
                                &out,
                                &raster_verify::ExtentExpect {
                                    bbox: Some(in_bbox),
                                    cell: Some((cur.transform.pixel_width.abs(), cur.transform.pixel_height.abs())),
                                    band_names: Some(in_names),
                                },
                            );
                            if g.status != "passed" {
                                return Err(fail(KError::new(g.code.as_deref().unwrap_or("EXTENT_DRIFT"), "extent", g.detail, "the clip changed the raster grid").at_stage(idx), &records));
                            }
                            passed_gates.push("nodata".to_string());
                            passed_gates.push("extent".to_string());
                            capabilities.push(json!({"what": "op:clip", "state": "verified"}));
                            records.push(json!({"i": idx, "op": "clip",
                                "params": {"rhs": rhs, "as": as_name, "mode": "raster-mask"}}));
                            current = Some(Cur::R(out));
                        }
                        None => return Err(fail(schema_err("clip without a current dataset"), &records)),
                    }
                }
                Stage::Intersect { rhs, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::V(ds)) => ds,
                        Some(Cur::R(_)) => return Err(fail(kind_err("intersect", false).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("intersect without a current dataset"), &records)),
                    };
                    let rhs_ds = bound_v.get(rhs).cloned().ok_or_else(|| fail(selector_not_found("input", rhs), &records))?;
                    verify::check_pair_crs(&cur, &rhs_ds, "intersect").map_err(|e| fail(e.at_stage(idx), &records))?;
                    let in_area = geomutil::dataset_area_m2(&cur);
                    let rhs_area = geomutil::dataset_area_m2(&rhs_ds);
                    let out = crate::ops::intersect(&cur, &rhs_ds).map_err(|e| fail(e.at_stage(idx), &records))?;
                    losses.extend(out.losses.iter().cloned());
                    let gates = self
                        .check_output(&out.ds, &cur, Some(&rhs_ds), verify::AreaRule::Shrink, in_area, rhs_area)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    passed_gates.extend(gates);
                    capabilities.push(json!({"what": "op:intersect", "state": "verified"}));
                    records.push(json!({"i": idx, "op": "intersect",
                        "params": {"rhs": rhs, "as": as_name},
                        "path": out.path.as_ref().map(|p| p.envelope_json()),
                        "workplane": if cur.coord_crs().is_geographic() { "analysis-plane(web-mercator)" } else { "plane(own-crs)" }}));
                    current = Some(Cur::V(out.ds));
                }
                Stage::SpatialJoin { rhs, predicate, agg, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::V(ds)) => ds,
                        Some(Cur::R(_)) => return Err(fail(kind_err("spatial_join", false).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("spatial_join without a current dataset"), &records)),
                    };
                    let rhs_ds = bound_v.get(rhs).cloned().ok_or_else(|| fail(selector_not_found("input", rhs), &records))?;
                    verify::check_pair_crs(&cur, &rhs_ds, "spatial_join").map_err(|e| fail(e.at_stage(idx), &records))?;
                    if let Some((field, _)) = agg {
                        Self::resolve_field(&rhs_ds, field).map_err(|e| fail(e.at_stage(idx), &records))?;
                    }
                    let in_area = geomutil::dataset_area_m2(&cur);
                    let out = crate::ops::spatial_join(&cur, &rhs_ds, predicate, agg.as_ref().map(|(f, g)| (f.as_str(), g.as_str())))
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    losses.extend(out.losses.iter().cloned());
                    let gates = self
                        .check_output(&out.ds, &cur, None, verify::AreaRule::Any, in_area, None)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    passed_gates.extend(gates);
                    capabilities.push(json!({"what": "op:spatial_join", "state": "verified"}));
                    records.push(json!({"i": idx, "op": "spatial_join",
                        "params": {"rhs": rhs, "predicate": predicate,
                                   "agg": agg.as_ref().map(|(f, g)| json!({"field": f, "fn": g})), "as": as_name},
                        "boundary_ambiguous": out.boundary.as_ref().map(|b| b.ambiguous_rows.len()).unwrap_or(0),
                        "boundary_epsilon_m": out.boundary.as_ref().map(|b| b.epsilon_m),
                        "workplane": if cur.coord_crs().is_geographic() { "analysis-plane(web-mercator)" } else { "plane(own-crs)" }}));
                    current = Some(Cur::V(out.ds));
                }
                Stage::Reproject { epsg, resample, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::R(r)) => r,
                        Some(Cur::V(_)) => return Err(fail(kind_err("reproject", true).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("reproject without a current dataset"), &records)),
                    };
                    // Resample legality is judged before any pixel moves.
                    if let Some(problem) = crate::raster::check_resample_legal(&cur.data_kind, resample) {
                        return Err(fail(
                            KError::new("RESAMPLE_ILLEGAL", "resample", problem, "use resample nearest for categorical data")
                                .at_stage(idx),
                            &records,
                        ));
                    }
                    let src_state = crs_state(cur.epsg);
                    let dst_state = crs_state(*epsg);
                    let needs_fallback = src_state == "unverified" || dst_state == "unverified";
                    let (tr_f, tr_i) = if needs_fallback {
                        // Automatic downgrade to the proj channel, but
                        // in strict mode only against a reviewer's permit
                        // bound to this plan (manual release).
                        if strict {
                            let released = permit.is_some_and(|p| self.check_permit_for_plan(p, plan_id).is_ok());
                            if !released {
                                return Err(fail(
                                    KError::new(
                                        "CRS_UNVERIFIED",
                                        "crs",
                                        format!(
                                            "reproject EPSG:{} -> EPSG:{epsg} involves an unverified CRS (source state={src_state}, target state={dst_state}); strict mode requires a manual release via plan + review/approve",
                                            cur.epsg
                                        ),
                                        "approve the frozen plan to release the proj fallback, or restrict the pipe to verified CRS codes",
                                    )
                                    .at_stage(idx),
                                    &records,
                                ));
                            }
                        }
                        (
                            CrsTransformer::fallback_from_env(cur.epsg, *epsg).map_err(|e| fail(e.at_stage(idx), &records))?,
                            CrsTransformer::fallback_from_env(*epsg, cur.epsg).map_err(|e| fail(e.at_stage(idx), &records))?,
                        )
                    } else {
                        (
                            CrsTransformer::terrio(cur.epsg, *epsg).map_err(|e| fail(e.at_stage(idx), &records))?,
                            CrsTransformer::terrio(*epsg, cur.epsg).map_err(|e| fail(e.at_stage(idx), &records))?,
                        )
                    };
                    // Independent resolution estimate for the extent gate:
                    // the ground size of one source pixel in target units.
                    let t = cur.transform;
                    let est_cell = {
                        let c = t.to_world(0.5, 0.5);
                        let cxp = t.to_world(1.5, 0.5);
                        let cyp = t.to_world(0.5, 1.5);
                        // one batched call instead of three
                        // single-point calls (each used to be a fallback
                        // round trip).
                        let tp = tr_f
                            .transform_points(&[(c.x, c.y), (cxp.x, cxp.y), (cyp.x, cyp.y)])
                            .map_err(|e| fail(e.at_stage(idx), &records))?;
                        let (pc, px, py) = (tp[0], tp[1], tp[2]);
                        (
                            ((px.0 - pc.0).powi(2) + (px.1 - pc.1).powi(2)).sqrt(),
                            ((py.0 - pc.0).powi(2) + (py.1 - pc.1).powi(2)).sqrt(),
                        )
                    };
                    let out = crate::raster::reproject(&cur, *epsg, resample, &tr_f, &tr_i)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    // Output gates, all judged on the produced raster.
                    let g = raster_verify::gate_raster_crs(&out, Some(*epsg));
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("CRS_MISMATCH"), "crs", g.detail, "the reproject produced the wrong CRS").at_stage(idx), &records));
                    }
                    let g = raster_verify::gate_resample(&out, Some(resample));
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("RESAMPLE_ILLEGAL"), "resample", g.detail, "the reproject's recorded method disagrees with the plan").at_stage(idx), &records));
                    }
                    let g = raster_verify::gate_nodata(&out);
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "the reproject produced inconsistent statistics").at_stage(idx), &records));
                    }
                    let (ocx, ocy) = (out.transform.pixel_width.abs(), out.transform.pixel_height.abs());
                    if (ocx - est_cell.0).abs() > est_cell.0 * 0.05 || (ocy - est_cell.1).abs() > est_cell.1 * 0.05 {
                        return Err(fail(
                            KError::new(
                                "RES_DRIFT",
                                "extent",
                                format!("reproject output resolution ({ocx}, {ocy}) drifts more than 5% from the independently estimated ({}, {})", est_cell.0, est_cell.1),
                                "the warp grid construction is suspect; treat this build as broken and report it",
                            )
                            .at_stage(idx),
                            &records,
                        ));
                    }
                    let g = raster_verify::gate_extent(
                        &out,
                        &raster_verify::ExtentExpect {
                            bbox: None,
                            cell: None,
                            band_names: Some(cur.bands.iter().map(|b| b.name.clone()).collect()),
                        },
                    );
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("BAND_ORDER"), "extent", g.detail, "the reproject changed the band order").at_stage(idx), &records));
                    }
                    passed_gates.extend(["crs".to_string(), "resample".to_string(), "nodata".to_string(), "extent".to_string()]);
                    capabilities.push(json!({
                        "what": format!("crs:EPSG:{epsg}"),
                        "state": if needs_fallback { "fallback-proj" } else { dst_state },
                    }));
                    records.push(json!({"i": idx, "op": "reproject",
                        "params": {"to_epsg": epsg, "resample": resample, "as": as_name,
                                   "src_state": src_state, "dst_state": dst_state,
                                   "channel": if needs_fallback { "fallback-proj" } else { "terrio" }}}));
                    current = Some(Cur::R(out));
                }
                Stage::Ndvi { nir, red, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::R(r)) => r,
                        Some(Cur::V(_)) => return Err(fail(kind_err("ndvi", true).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("ndvi without a current dataset"), &records)),
                    };
                    // Band-order gate first: a B04/B08 swap must fail here,
                    // not produce a plausible-looking wrong index.
                    check_band_role(nir, "nir").map_err(|e| fail(e.at_stage(idx), &records))?;
                    check_band_role(red, "red").map_err(|e| fail(e.at_stage(idx), &records))?;
                    let ni = cur.band_index(nir).map_err(|e| fail(e.at_stage(idx), &records))?;
                    let ri = cur.band_index(red).map_err(|e| fail(e.at_stage(idx), &records))?;
                    let out = crate::raster::ndvi(&cur, ni, ri);
                    let g = raster_verify::gate_ndvi_mask(&cur, ni, ri, &out);
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "the ndvi mask propagation is wrong").at_stage(idx), &records));
                    }
                    let g = raster_verify::gate_nodata(&out);
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "the ndvi produced inconsistent statistics").at_stage(idx), &records));
                    }
                    passed_gates.push("nodata".to_string());
                    capabilities.push(json!({"what": "op:ndvi", "state": "verified"}));
                    records.push(json!({"i": idx, "op": "ndvi",
                        "params": {"nir": nir, "red": red, "as": as_name}}));
                    current = Some(Cur::R(out));
                }
                Stage::ZonalStats { zones, field, stats, band, as_name } => {
                    let cur = match current.take() {
                        Some(Cur::R(r)) => r,
                        Some(Cur::V(_)) => return Err(fail(kind_err("zonal_stats", true).at_stage(idx), &records)),
                        None => return Err(fail(schema_err("zonal_stats without a current dataset"), &records)),
                    };
                    let zones_ds = bound_v.get(zones).cloned().ok_or_else(|| fail(selector_not_found("input", zones), &records))?;
                    let field_idx = Self::resolve_field(&zones_ds, field).map_err(|e| fail(e.at_stage(idx), &records))?;
                    let band_idx = match band {
                        Some(b) => cur.band_index(b).map_err(|e| fail(e.at_stage(idx), &records))?,
                        None => {
                            if cur.bands.len() == 1 {
                                0
                            } else {
                                return Err(fail(
                                    schema_err(format!(
                                        "zonal_stats on a {}-band raster requires band:<name>; refusing to guess a band by position",
                                        cur.bands.len()
                                    ))
                                    .at_stage(idx),
                                    &records,
                                ));
                            }
                        }
                    };
                    // The nodata gate runs before any statistic is taken:
                    // the raster's claimed stats must already be clean.
                    let g = raster_verify::gate_nodata(&cur);
                    if g.status != "passed" {
                        return Err(fail(KError::new(g.code.as_deref().unwrap_or("NODATA_POLLUTION"), "nodata", g.detail, "statistics over a nodata-polluted raster are refused").at_stage(idx), &records));
                    }
                    // Upstream contract: zone polygons in WGS 84 lon/lat.
                    let zones_ll = zones_ds
                        .in_lonlat()
                        .map_err(|e| fail(KError::new("OP_FAILED", "eval", format!("zones cannot be expressed in lon/lat: {e}"), "check the zones dataset CRS").at_stage(idx), &records))?;
                    let mut zones_parts: Vec<Vec<Vec<Vec<(f64, f64)>>>> = Vec::new();
                    for row in zones_ll.features.rows() {
                        match row.geometry() {
                            Some(g) => zones_parts.push(Self::polygon_parts(g)),
                            None => zones_parts.push(Vec::new()),
                        }
                    }
                    let results = crate::raster::zonal_stats(&cur, band_idx, &zones_parts)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    // Build the output: the zones dataset (original CRS)
                    // plus one z_<stat> field per requested statistic.
                    let mut out_fields: Vec<rustgis_data::Field> = zones_ds.fields.clone();
                    for s in stats {
                        out_fields.push(rustgis_data::Field::new(format!("z_{s}"), rustgis_data::FieldType::Double));
                    }
                    let mut out_ds = Dataset::new(
                        format!("{}-zonal", zones_ds.name),
                        zones_ds.geometry_type,
                        out_fields,
                    );
                    out_ds.held_in = zones_ds.held_in;
                    out_ds.crs = zones_ds.crs;
                    for (row, res) in zones_ds.features.rows().zip(results.iter()) {
                        let mut values: Vec<rustgis_data::Value> = row.values().cloned().collect();
                        for s in stats {
                            let v = match s.as_str() {
                                "count" => Some(res.count as f64),
                                "sum" => res.sum,
                                "mean" => res.mean,
                                "min" => res.min,
                                "max" => res.max,
                                _ => None,
                            };
                            values.push(match v {
                                Some(x) => rustgis_data::Value::Float(x),
                                None => rustgis_data::Value::Null,
                            });
                        }
                        let _ = field_idx;
                        out_ds.push(row.geometry().cloned(), values);
                    }
                    let zones_area = geomutil::dataset_area_m2(&zones_ds);
                    let gates = self
                        .check_output(&out_ds, &zones_ds, None, verify::AreaRule::Any, zones_area, None)
                        .map_err(|e| fail(e.at_stage(idx), &records))?;
                    passed_gates.extend(gates);
                    passed_gates.push("nodata".to_string());
                    capabilities.push(json!({"what": "op:zonal_stats", "state": "verified"}));
                    records.push(json!({"i": idx, "op": "zonal_stats",
                        "params": {"zones": zones, "field": field, "stats": stats,
                                   "band": cur.bands[band_idx].name.clone(), "as": as_name}}));
                    current = Some(Cur::V(out_ds));
                }
                Stage::Export { to, format } => {
                    // The write effect executes only against a consumed permit.
                    let pid = permit.ok_or_else(|| {
                        fail(
                            KError::new("PERMIT_REQUIRED", "policy", "export stage reached without a permit", "plan + review/approve first"),
                            &records,
                        )
                    })?;
                    match current.take() {
                        Some(Cur::V(cur)) => {
                            let fmt = format.clone().unwrap_or_else(|| {
                                std::path::Path::new(to)
                                    .extension()
                                    .and_then(|x| x.to_str())
                                    .unwrap_or("gpkg")
                                    .to_string()
                            });
                            self.check_permit_for_plan(pid, plan_id).map_err(|e| fail(e.at_stage(idx), &records))?;
                            self.consume_permit(pid);
                            let written = self
                                .do_write(&cur, to, &fmt, false, &[])
                                .map_err(|e| fail(e.at_stage(idx), &records))?;
                            losses.extend(written.loss.iter().cloned());
                            capabilities.push(json!({"what": format!("format:{fmt}:write"), "state": "verified"}));
                            records.push(json!({"i": idx, "op": "export", "params": {"to": to, "format": fmt}}));
                            export_result = Some(written.summary.clone());
                            current = Some(Cur::V(cur));
                        }
                        Some(Cur::R(cur)) => {
                            let fmt = format.clone().unwrap_or_else(|| "geotiff".to_string());
                            self.check_permit_for_plan(pid, plan_id).map_err(|e| fail(e.at_stage(idx), &records))?;
                            self.consume_permit(pid);
                            let written = self
                                .do_write_raster(&cur, to, &fmt, false, &[])
                                .map_err(|e| fail(e.at_stage(idx), &records))?;
                            losses.extend(written.loss.iter().cloned());
                            capabilities.push(json!({"what": format!("format:{fmt}:write"), "state": "verified"}));
                            records.push(json!({"i": idx, "op": "export", "params": {"to": to, "format": fmt}}));
                            export_result = Some(written.summary.clone());
                            current = Some(Cur::R(cur));
                        }
                        None => return Err(fail(schema_err("export without a current dataset"), &records)),
                    }
                }
            }
        }

        let (out_handle, out_fingerprint, summary, stats) = match current {
            Some(Cur::V(out_ds)) => {
                let h = self.register(out_ds.clone(), "pipe-output".to_string(), None, Vec::new(), Vec::new());
                let entry = self.entry(&h).map_err(|e| (e, json!({})))?;
                let s = self.summary(&h, entry, false);
                let st = json!({
                    "feature_count": out_ds.features.len(),
                    "area_m2": geomutil::dataset_area_m2(&out_ds),
                    "area_native": geomutil::dataset_area_native(&out_ds),
                    "area_native_unit": if out_ds.coord_crs().is_geographic() { "deg2" } else { "native2" },
                });
                (h, entry.fingerprint.clone(), s, st)
            }
            Some(Cur::R(out_r)) => {
                let h = self.register_raster(out_r.clone(), "pipe-output".to_string(), None);
                let entry = self.raster_entry(&h).map_err(|e| (e, json!({})))?;
                let s = self.summary_raster(&h, entry, false);
                let st = json!({
                    "size": [out_r.width, out_r.height],
                    "bands": out_r.bands.iter().enumerate().map(|(i, b)| {
                        let ms = out_r.masked_stats(i);
                        json!({"name": b.name, "count": ms.count, "mean": ms.mean})
                    }).collect::<Vec<_>>(),
                });
                (h, entry.fingerprint.clone(), s, st)
            }
            None => return Err(fail(schema_err("pipe produced no dataset"), &records)),
        };
        let mut envelope = json!({
            "ok": true,
            "envelope_version": 1,
            "plan_id": plan_id,
            "permit_id": permit,
            "inputs": input_meta,
            "stages": records,
            "verify": {"passed": passed_gates, "failed": []},
            "loss": losses,
            "output": {
                "handle": out_handle,
                "fingerprint": out_fingerprint,
                "summary": summary,
            },
            "capabilities_used": capabilities,
        });
        envelope["stats"] = stats;
        if let Some(w) = &export_result {
            envelope["output"]["file"] = w.clone();
        }
        self.write_envelope(&envelope);
        Ok(envelope)
    }

    /// Polygon parts of a geometry as plain coordinate tuples:
    /// parts → rings → (x, y) points. Non-polygons yield no parts.
    fn polygon_parts(g: &rustgis_data::Geometry) -> Vec<Vec<Vec<(f64, f64)>>> {
    match g {
        rustgis_data::Geometry::Polygon(parts) => parts
            .iter()
            .map(|part| {
                part.iter()
                    .map(|ring| ring.iter().map(|c| (c.x, c.y)).collect())
                    .collect()
            })
            .collect(),
        _ => Vec::new(),
    }
}
    /// Post-operator invariant shell (design summary §4): CRS, topology, fragments,
    /// area/units — all judged on the read-back output dataset.
    fn check_output(
        &self,
        out: &Dataset,
        input: &Dataset,
        rhs: Option<&Dataset>,
        rule: verify::AreaRule,
        in_area: Option<f64>,
        rhs_area: Option<f64>,
    ) -> Result<Vec<String>, KError> {
        let mut passed = Vec::new();
        let crs = verify::gate_crs(out, Some(input.coord_crs().epsg()));
        if crs.status != "passed" {
            return Err(KError::new(
                crs.code.as_deref().unwrap_or("CRS_MISMATCH"),
                "crs",
                format!("operator output failed the crs gate: {}", crs.detail),
                "the operator changed the CRS silently; treat this build as broken and report it",
            ));
        }
        passed.push("crs".to_string());
        let topo = verify::gate_topology(out);
        if topo.status != "passed" {
            return Err(KError::new(
                topo.code.as_deref().unwrap_or("GEOM_INVALID"),
                "topology",
                topo.detail.clone(),
                "the operator produced invalid geometry; the result was discarded, not registered",
            ));
        }
        passed.push("topology".to_string());
        if let Some(r) = rhs {
            let frag = verify::gate_fragments(out, input.features.len(), r.features.len());
            if frag.status != "passed" {
                return Err(KError::new(
                    frag.code.as_deref().unwrap_or("TOPOLOGY_FRAGMENT"),
                    "topology",
                    frag.detail.clone(),
                    "inspect the inputs for sliver-producing overlaps, then re-run",
                ));
            }
        }
        let units = verify::gate_area_units(out, rule, in_area, rhs_area);
        if units.status != "passed" {
            return Err(KError::new(
                units.code.as_deref().unwrap_or("UNIT_MISMATCH"),
                "units",
                units.detail.clone(),
                "check the operator's working plane and the CRS units, then re-run",
            ));
        }
        if rule == verify::AreaRule::Shrink {
            if let Some(ra) = rhs_area {
                let per_feature = verify::gate_feature_within_rhs(out, ra);
                if per_feature.status != "passed" {
                    return Err(KError::new(
                        per_feature.code.as_deref().unwrap_or("AREA_NOT_CONSERVED"),
                        "units",
                        per_feature.detail.clone(),
                        "check the overlay inputs and the working plane, then re-run",
                    ));
                }
            }
        }
        passed.push("units".to_string());
        Ok(passed)
    }

    // ------------------------------ verify -------------------------------

    pub fn tool_verify(&mut self, args: &Json) -> Json {
        let handle = args.get("handle").and_then(|v| v.as_str());
        let Some(handle) = handle else {
            return schema_err("verify requires a string 'handle'").to_result(json!({}));
        };
        let gates: Option<Vec<String>> = args.get("gates").map(|g| {
            g.as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        });
        if let Some(list) = &gates {
            for g in list {
                if !["crs", "nodata", "resample", "extent", "topology", "units"].contains(&g.as_str()) {
                    return schema_err(format!("unknown gate '{g}'")).to_result(json!({}));
                }
            }
        }
        if let Ok(re) = self.raster_entry(handle) {
            // Raster verify: the three raster gates judge for real;
            // the two geometry gates honestly report not_supported.
            let want = |g: &str| gates.as_ref().is_none_or(|list| list.iter().any(|x| x == g));
            let mut passed: Vec<String> = Vec::new();
            let mut failed: Vec<Json> = Vec::new();
            let mut not_supported: Vec<String> = Vec::new();
            let judge = |outcome: verify::GateOutcome, passed: &mut Vec<String>, failed: &mut Vec<Json>| {
                if outcome.status == "passed" {
                    passed.push(outcome.gate.clone());
                } else {
                    failed.push(json!({"gate": outcome.gate, "code": outcome.code, "detail": outcome.detail}));
                }
            };
            if want("crs") {
                judge(raster_verify::gate_raster_crs(&re.r, re.declared_epsg), &mut passed, &mut failed);
            }
            if want("nodata") {
                judge(raster_verify::gate_nodata(&re.r), &mut passed, &mut failed);
            }
            if want("resample") {
                judge(raster_verify::gate_resample(&re.r, None), &mut passed, &mut failed);
            }
            if want("extent") {
                judge(
                    raster_verify::gate_extent(
                        &re.r,
                        &raster_verify::ExtentExpect { bbox: None, cell: None, band_names: None },
                    ),
                    &mut passed,
                    &mut failed,
                );
            }
            for g in ["topology", "units"] {
                if want(g) {
                    not_supported.push(g.to_string());
                }
            }
            return json!({
                "ok": failed.is_empty(),
                "handle": handle,
                "kind": "raster",
                "passed": passed,
                "failed": failed,
                "not_supported": not_supported,
            });
        }
        let e = match self.entry(handle) {
            Ok(e) => e,
            Err(e) => return e.to_result(json!({})),
        };
        let rep = verify::run_gates(&e.ds, gates.as_deref(), e.declared_epsg);
        json!({
            "ok": rep.ok(),
            "handle": handle,
            "passed": rep.passed,
            "failed": rep.failed,
            "not_supported": rep.not_supported,
        })
    }

    // ------------------------------ export -------------------------------


    /// Shared write path for the export tool and the pipe export stage.
    /// Writes to a temp sibling first; under `strict`, any unallowed loss
    /// removes the temp file and fails with LOSS_BLOCKED (no partial file).
    pub fn do_write(&self, ds: &Dataset, to: &str, format: &str, strict: bool, allow: &[String]) -> Result<Written, KError> {
        let ext = match format {
            "gpkg" => "gpkg",
            "fgb" => "fgb",
            "geojson" => "geojson",
            other => {
                return Err(schema_err(format!("format '{other}' not in gpkg|fgb|geojson")));
            }
        };
        let target = PathBuf::from(to);
        let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("out").to_string();
        let dir = target.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let temp = dir.join(format!("{stem}.tmp.{ext}"));
        let (left_out, _table, notes) = rustgis_data::io::write_path_to(ds, &temp, ds.coord_crs(), &rustgis_data::io::GpkgTable::default())
            .map_err(|e| KError::new("WRITE_FAILED", "export", format!("write to {to} failed: {e}"), "check the target path and format, then retry"))?;
        let mut loss: Vec<LossEntry> = notes
            .iter()
            .filter_map(|n| {
                n.loss.map(|code| LossEntry {
                    code: code.spec().id.to_string(),
                    kind: format!("{:?}", code.spec().kind).to_lowercase(),
                    text: n.text.clone(),
                    action: code.spec().action.to_string(),
                })
            })
            .collect();
        if left_out > 0 && loss.is_empty() {
            loss.push(LossEntry {
                code: "EXPORT_LEFT_OUT".into(),
                kind: "dropped".into(),
                text: format!("{left_out} feature(s) could not be held by the target format"),
                action: "write to GeoPackage or FlatGeobuf, which hold every feature".into(),
            });
        }
        if strict {
            let blocked: Vec<&LossEntry> = loss.iter().filter(|l| !allow.iter().any(|a| a == &l.code)).collect();
            if !blocked.is_empty() {
                let _ = std::fs::remove_file(&temp);
                return Err(KError::new(
                    "LOSS_BLOCKED",
                    "export",
                    format!(
                        "strict export blocked by {} unallowed loss(es): {}",
                        blocked.len(),
                        blocked.iter().map(|l| l.code.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                    "add the codes to 'allow' if the loss is acceptable, or choose a lossless format",
                ));
            }
        }
        std::fs::rename(&temp, &target).map_err(|e| {
            KError::new("WRITE_FAILED", "export", format!("cannot move the written file into place at {to}: {e}"), "check the target directory permissions")
        })?;
        let bytes = std::fs::read(&target).unwrap_or_default();
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        h.update(&bytes);
        let fp = {
            let d = h.finalize();
            let mut s = String::from("sha256:");
            for b in d {
                s.push_str(&format!("{b:02x}"));
            }
            s
        };
        Ok(Written {
            summary: json!({"path": to, "format": ext, "bytes": bytes.len(), "fingerprint": fp, "left_out": left_out}),
            loss,
        })
    }

    /// Raster write path: GeoTIFF through the pinned upstream writer, with
    /// the same temp-then-rename discipline as `do_write` and a read-back
    /// check — band names, CRS and grid must survive the round trip, or
    /// the difference is reported as a Loss (and blocks a strict export).
    pub fn do_write_raster(&self, r: &RasterData, to: &str, format: &str, strict: bool, allow: &[String]) -> Result<Written, KError> {
        match format {
            "geotiff" | "cog" | "tif" => {}
            other => {
                return Err(schema_err(format!("raster format '{other}' not in geotiff|cog|tif")));
            }
        }
        let target = PathBuf::from(to);
        let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("out").to_string();
        let dir = target.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let temp = dir.join(format!("{stem}.tmp.tif"));
        crate::raster::write_geotiff(r, &temp)?;
        // Read-back, with retries: the upstream reader verifies a
        // FileRevision that includes ctime, and the first read of a
        // just-written file can update its atime (bumping ctime) and trip
        // the "file changed while reading" check. The first attempt
        // settles the timestamps; a later attempt then verifies cleanly.
        // A file that still fails after retries is reported, not excused.
        let mut read_back = crate::raster::read_raster_file(&temp);
        for _ in 0..3 {
            if read_back.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
            read_back = crate::raster::read_raster_file(&temp);
        }
        let mut loss: Vec<LossEntry> = Vec::new();
        match read_back {
            Ok(back) => {
                let want: Vec<String> = r.bands.iter().map(|b| b.name.clone()).collect();
                let got: Vec<String> = back.bands.iter().map(|b| b.name.clone()).collect();
                if want != got {
                    loss.push(LossEntry {
                        code: "RASTER_BAND_NAMES".into(),
                        kind: "metadata".into(),
                        text: format!("band names {want:?} did not survive the GeoTIFF round trip (read back {got:?})"),
                        action: "keep band semantics in the in-kernel raster; treat the exported GeoTIFF as data-only".into(),
                    });
                }
                if back.epsg != r.epsg || back.width != r.width || back.height != r.height {
                    loss.push(LossEntry {
                        code: "RASTER_GRID_LOSS".into(),
                        kind: "metadata".into(),
                        text: format!(
                            "grid changed in the GeoTIFF round trip: EPSG {}->{} , {}x{} -> {}x{}",
                            r.epsg, back.epsg, r.width, r.height, back.width, back.height
                        ),
                        action: "treat this writer build as broken and report it".into(),
                    });
                }
            }
            Err(e) => {
                let _ = std::fs::remove_file(&temp);
                return Err(e);
            }
        }
        if strict {
            let blocked: Vec<&LossEntry> = loss.iter().filter(|l| !allow.iter().any(|a| a == &l.code)).collect();
            if !blocked.is_empty() {
                let _ = std::fs::remove_file(&temp);
                return Err(KError::new(
                    "LOSS_BLOCKED",
                    "export",
                    format!(
                        "strict export blocked by {} unallowed loss(es): {}",
                        blocked.len(),
                        blocked.iter().map(|l| l.code.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                    "add the codes to 'allow' if the loss is acceptable",
                ));
            }
        }
        std::fs::rename(&temp, &target).map_err(|e| {
            KError::new("WRITE_FAILED", "export", format!("cannot move the written file into place at {to}: {e}"), "check the target directory permissions")
        })?;
        let bytes = std::fs::read(&target).unwrap_or_default();
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        h.update(&bytes);
        let fp = {
            let d = h.finalize();
            let mut s = String::from("sha256:");
            for b in d {
                s.push_str(&format!("{b:02x}"));
            }
            s
        };
        Ok(Written {
            summary: json!({"path": to, "format": "tif", "bytes": bytes.len(), "fingerprint": fp, "left_out": 0}),
            loss,
        })
    }

    pub fn tool_export(&mut self, args: &Json) -> Json {
        match self.export_inner(args) {
            Ok(v) => v,
            Err(e) => e.to_result(json!({})),
        }
    }

    fn export_inner(&mut self, args: &Json) -> Result<Json, KError> {
        let handle = args.get("handle").and_then(|v| v.as_str()).ok_or_else(|| schema_err("export requires 'handle'"))?;
        let to = args.get("to").and_then(|v| v.as_str()).ok_or_else(|| schema_err("export requires 'to'"))?;
        let format = args.get("format").and_then(|v| v.as_str()).ok_or_else(|| schema_err("export requires 'format'"))?;
        let strict = args.get("strict").and_then(|v| v.as_bool()).unwrap_or(false);
        let allow: Vec<String> = args
            .get("allow")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let is_raster = self.rasters.contains_key(handle);
        let input_fp = if is_raster {
            self.raster_entry(handle)?.fingerprint.clone()
        } else {
            entry_fingerprint(&self.entry(handle)?.ds)
        };
        let ds_clone: Option<Dataset> = if is_raster { None } else { Some(self.entry(handle)?.ds.clone()) };
        let raster_clone: Option<RasterData> = if is_raster { Some(self.raster_entry(handle)?.r.clone()) } else { None };
        // Policy: a standalone export is a write effect and always needs a
        // one-time permit bound to exactly this (handle, to).
        let permit_id = args.get("permit").and_then(|v| v.as_str()).ok_or_else(|| {
            self.audit_note("permit_missing", json!({"tool": "export", "handle": handle, "to": to}));
            KError::new(
                "PERMIT_REQUIRED",
                "policy",
                "export is a write effect and requires a one-time permit".to_string(),
                "obtain a permit via review/approve with {export:{handle,to}}, then retry with 'permit'",
            )
        })?;
        {
            let p = self.permits.get(permit_id).ok_or_else(|| {
                KError::new("PERMIT_INVALID", "policy", format!("permit {permit_id} does not exist"), "obtain a permit via review/approve")
            })?;
            if p.used {
                return Err(KError::new(
                    "PERMIT_USED",
                    "policy",
                    format!("permit {permit_id} was already consumed; permits are one-time"),
                    "request a fresh permit via review/approve",
                ));
            }
            if p.export.as_ref() != Some(&(handle.to_string(), to.to_string())) {
                return Err(KError::new(
                    "PERMIT_INVALID",
                    "policy",
                    format!("permit {permit_id} is not bound to export of {handle} to {to}"),
                    "request a permit bound to this handle and target via review/approve",
                ));
            }
        }
        let written = match (&ds_clone, &raster_clone) {
            (Some(ds), _) => self.do_write(ds, to, format, strict, &allow)?,
            (_, Some(r)) => self.do_write_raster(r, to, format, strict, &allow)?,
            _ => unreachable!("handle is neither vector nor raster"),
        };
        self.consume_permit(permit_id);
        let envelope = json!({
            "ok": true,
            "envelope_version": 1,
            "tool": "export",
            "permit_id": permit_id,
            "inputs": [{"handle": handle, "fingerprint": input_fp}],
            "verify": {"passed": [], "failed": []},
            "loss": written.loss,
            "output": {"file": written.summary},
        });
        self.write_envelope(&envelope);
        Ok(envelope)
    }

    fn audit_note(&mut self, event: &str, detail: Json) {
        self.audit.push(json!({"ts": now_secs(), "event": event, "detail": detail}));
    }

    fn write_envelope(&self, envelope: &Json) {
        let _ = std::fs::create_dir_all(&self.envelope_dir);
        let name = format!(
            "env-{}-{}.json",
            envelope.get("plan_id").and_then(|v| v.as_str()).unwrap_or("direct"),
            now_secs()
        );
        let _ = std::fs::write(self.envelope_dir.join(name), serde_json::to_string_pretty(envelope).unwrap_or_default());
    }

    // ----------------------------- dispatch ------------------------------

    pub fn call_tool(&mut self, name: &str, args: &Json) -> Json {
        match name {
            "inspect" => self.tool_inspect(args),
            "plan" => self.tool_plan(args),
            "eval" => self.tool_eval(args),
            "verify" => self.tool_verify(args),
            "export" => self.tool_export(args),
            other => schema_err(format!("unknown tool '{other}'")).to_result(json!({})),
        }
    }
}

fn entry_fingerprint(ds: &Dataset) -> String {
    geomutil::fingerprint(ds)
}

fn parse_inputs(args: &Json) -> Result<HashMap<String, String>, KError> {
    let obj = args
        .get("inputs")
        .and_then(|v| v.as_object())
        .ok_or_else(|| schema_err("'inputs' must be an object mapping semantic names to ds_ handles"))?;
    let mut out = HashMap::new();
    for (k, v) in obj {
        let h = v.as_str().ok_or_else(|| schema_err(format!("input '{k}' must be a handle string")))?;
        out.insert(k.clone(), h.to_string());
    }
    Ok(out)
}
