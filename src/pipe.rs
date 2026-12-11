//! Geo-Pipe parser (design summary §3).
//! Grammar:
//!   pipe  := stage ("|" stage)*
//!   stage := "load" "@"NAME
//!          | "buffer" NUMBER UNIT ("as" NAME)?
//!          | "clip" "@"NAME
//!          | "intersect" "@"NAME
//!          | "spatial_join" "layer:"@"NAME "on" PRED
//!                ("agg" "field:"NAME AGGFN)? ("as" NAME)?
//!          | "export" "to" PATH ("format" EXT)?
//! Quantities must carry a unit (m|km for buffer); bare numbers are illegal.
//! Layers/fields are selected by semantic name only — there is no syntax for
//! an integer index anywhere in the language.

use crate::error::{schema_err, KResult};

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Load { input: String },
    Buffer { dist_m: f64, as_name: Option<String> },
    Clip { rhs: String, as_name: Option<String> },
    Intersect { rhs: String, as_name: Option<String> },
    SpatialJoin { rhs: String, predicate: String, agg: Option<(String, String)>, as_name: Option<String> },
    // Raster stages. `clip` is shared: on a raster current it masks
    // by the rhs polygons instead of overlaying.
    Reproject { epsg: u16, resample: String, as_name: Option<String> },
    Ndvi { nir: String, red: String, as_name: Option<String> },
    ZonalStats { zones: String, field: String, stats: Vec<String>, band: Option<String>, as_name: Option<String> },
    Export { to: String, format: Option<String> },
}

impl Stage {
    pub fn verb(&self) -> &'static str {
        match self {
            Stage::Load { .. } => "load",
            Stage::Buffer { .. } => "buffer",
            Stage::Clip { .. } => "clip",
            Stage::Intersect { .. } => "intersect",
            Stage::SpatialJoin { .. } => "spatial_join",
            Stage::Reproject { .. } => "reproject",
            Stage::Ndvi { .. } => "ndvi",
            Stage::ZonalStats { .. } => "zonal_stats",
            Stage::Export { .. } => "export",
        }
    }
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Stage::Buffer { as_name, .. }
            | Stage::Clip { as_name, .. }
            | Stage::Intersect { as_name, .. }
            | Stage::SpatialJoin { as_name, .. }
            | Stage::Reproject { as_name, .. }
            | Stage::Ndvi { as_name, .. }
            | Stage::ZonalStats { as_name, .. } => as_name.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pipe {
    pub stages: Vec<Stage>,
    pub text: String,
}

impl Pipe {
    pub fn has_export(&self) -> bool {
        self.stages.iter().any(|s| matches!(s, Stage::Export { .. }))
    }
    /// Effects derivation (design summary §7.1): an export stage is a file write.
    pub fn effects(&self) -> Vec<String> {
        let mut e = Vec::new();
        for s in &self.stages {
            if let Stage::Export { to, .. } = s {
                e.push(format!("file:write:{to}"));
            }
        }
        e
    }
}

fn parse_quantity(tok: &str, next: Option<&str>) -> KResult<(f64, Option<String>)> {
    // Attached form "500m" / "0.5km", or split form "500" "m".
    let split_at = tok.find(|c: char| c.is_ascii_alphabetic());
    let (num_s, unit) = match split_at {
        Some(i) => (&tok[..i], tok[i..].to_string()),
        None => match next {
            Some(u) => (tok, u.to_string()),
            None => {
                return Err(schema_err(format!(
                    "quantity '{tok}' has no unit; Geo-Pipe quantities must carry a unit (m|km)"
                )))
            }
        },
    };
    let v: f64 = num_s
        .parse()
        .map_err(|_| schema_err(format!("quantity '{tok}' does not start with a number")))?;
    let consumed = if split_at.is_some() { None } else { Some(unit.clone()) };
    let factor = match unit.as_str() {
        "m" => 1.0,
        "km" => 1000.0,
        "deg" | "px" => {
            return Err(crate::error::KError::new(
                "UNIT_MISMATCH",
                "units",
                format!("unit '{unit}' cannot measure a buffer distance"),
                "use metres (m) or kilometres (km) for buffer",
            ))
        }
        other => return Err(schema_err(format!("unknown unit '{other}'; expected m|km"))),
    };
    Ok((v * factor, consumed))
}

pub fn parse(text: &str) -> KResult<Pipe> {
    let raw: Vec<&str> = text.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if raw.is_empty() {
        return Err(schema_err("empty pipe"));
    }
    let mut stages = Vec::new();
    for (idx, part) in raw.iter().enumerate() {
        let toks: Vec<&str> = part.split_whitespace().collect();
        let verb = toks[0];
        let stage = match verb {
            "load" => {
                if idx != 0 {
                    return Err(schema_err("load is only legal as the first stage"));
                }
                let name = toks
                    .get(1)
                    .and_then(|t| t.strip_prefix('@'))
                    .ok_or_else(|| schema_err("load expects @name referring to plan inputs"))?;
                Stage::Load { input: name.to_string() }
            }
            "buffer" => {
                let q = toks.get(1).ok_or_else(|| schema_err("buffer expects a quantity, e.g. buffer 500m"))?;
                let (dist_m, consumed) = parse_quantity(q, toks.get(2).copied())?;
                let rest = if consumed.is_some() { &toks[3.min(toks.len())..] } else { &toks[2.min(toks.len())..] };
                let as_name = parse_as(rest)?;
                Stage::Buffer { dist_m, as_name }
            }
            "clip" | "intersect" => {
                let name = toks
                    .get(1)
                    .and_then(|t| t.strip_prefix('@'))
                    .ok_or_else(|| schema_err(format!("{verb} expects @name referring to plan inputs")))?;
                let as_name = parse_as(&toks[2.min(toks.len())..])?;
                if verb == "clip" {
                    Stage::Clip { rhs: name.to_string(), as_name }
                } else {
                    Stage::Intersect { rhs: name.to_string(), as_name }
                }
            }
            "spatial_join" => {
                // spatial_join layer:@zones on within agg field:pop sum as joined
                let mut rhs = None;
                let mut predicate = None;
                let mut agg = None;
                let mut as_name = None;
                let mut i = 1;
                while i < toks.len() {
                    match toks[i] {
                        t if t.starts_with("layer:@") => {
                            rhs = Some(t["layer:@".len()..].to_string());
                            i += 1;
                        }
                        "on" => {
                            predicate = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("spatial_join: 'on' expects a predicate"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        "agg" => {
                            let field = toks
                                .get(i + 1)
                                .and_then(|t| t.strip_prefix("field:"))
                                .ok_or_else(|| schema_err("spatial_join: 'agg' expects field:<name>"))?;
                            let f = toks
                                .get(i + 2)
                                .ok_or_else(|| schema_err("spatial_join: 'agg' expects a function (sum|mean|min|max|count)"))?;
                            if !["sum", "mean", "min", "max", "count"].contains(f) {
                                return Err(schema_err(format!("spatial_join: unknown agg function '{f}'")));
                            }
                            agg = Some((field.to_string(), f.to_string()));
                            i += 3;
                        }
                        "as" => {
                            as_name = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("'as' expects a semantic name"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        other => return Err(schema_err(format!("spatial_join: unexpected token '{other}'"))),
                    }
                }
                let rhs = rhs.ok_or_else(|| schema_err("spatial_join expects layer:@name"))?;
                let predicate = predicate.ok_or_else(|| schema_err("spatial_join expects 'on <predicate>'"))?;
                if !["within", "intersects", "contains"].contains(&predicate.as_str()) {
                    return Err(schema_err(format!(
                        "spatial_join: predicate '{predicate}' not in the supported subset (within|intersects|contains)"
                    )));
                }
                Stage::SpatialJoin { rhs, predicate, agg, as_name }
            }
            "reproject" => {
                // reproject EPSG:32649 resample bilinear [as NAME]
                // The resample method must be written out: a silent default
                // is exactly the failure the resample gate exists to catch
                // (design summary §3.3/§4.1), so a missing method is SCHEMA_INVALID.
                let target = toks
                    .get(1)
                    .and_then(|t| t.strip_prefix("EPSG:"))
                    .ok_or_else(|| schema_err("reproject expects a target like EPSG:32649"))?;
                let epsg: u16 = target
                    .parse()
                    .map_err(|_| schema_err(format!("reproject: '{target}' is not an EPSG code")))?;
                let mut resample = None;
                let mut as_name = None;
                let mut i = 2;
                while i < toks.len() {
                    match toks[i] {
                        "resample" => {
                            let m = toks
                                .get(i + 1)
                                .ok_or_else(|| schema_err("reproject: 'resample' expects a method"))?;
                            if !crate::raster::resample_methods().contains(m) {
                                return Err(schema_err(format!(
                                    "reproject: resample method '{m}' not in nearest|bilinear|cubic"
                                )));
                            }
                            resample = Some(m.to_string());
                            i += 2;
                        }
                        "as" => {
                            as_name = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("'as' expects a semantic name"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        other => return Err(schema_err(format!("reproject: unexpected token '{other}'"))),
                    }
                }
                let resample = resample.ok_or_else(|| {
                    schema_err("reproject requires an explicit 'resample <method>'; there is no silent default")
                })?;
                Stage::Reproject { epsg, resample, as_name }
            }
            "ndvi" => {
                // ndvi nir band:B08 red band:B04 [as NAME]
                let mut nir = None;
                let mut red = None;
                let mut as_name = None;
                let mut i = 1;
                while i < toks.len() {
                    match toks[i] {
                        "nir" | "red" => {
                            let role = toks[i];
                            let band = toks
                                .get(i + 1)
                                .and_then(|t| t.strip_prefix("band:"))
                                .ok_or_else(|| schema_err(format!("ndvi: '{role}' expects band:<name>")))?;
                            if role == "nir" {
                                nir = Some(band.to_string());
                            } else {
                                red = Some(band.to_string());
                            }
                            i += 2;
                        }
                        "as" => {
                            as_name = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("'as' expects a semantic name"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        other => return Err(schema_err(format!("ndvi: unexpected token '{other}'"))),
                    }
                }
                let nir = nir.ok_or_else(|| schema_err("ndvi expects 'nir band:<name>'"))?;
                let red = red.ok_or_else(|| schema_err("ndvi expects 'red band:<name>'"))?;
                Stage::Ndvi { nir, red, as_name }
            }
            "zonal_stats" => {
                // zonal_stats zones @zones field:zone_id stats mean,count [band:NDVI] [as NAME]
                let mut zones = None;
                let mut field = None;
                let mut stats = None;
                let mut band = None;
                let mut as_name = None;
                let mut i = 1;
                while i < toks.len() {
                    match toks[i] {
                        "zones" => {
                            zones = Some(
                                toks.get(i + 1)
                                    .and_then(|t| t.strip_prefix('@'))
                                    .ok_or_else(|| schema_err("zonal_stats: 'zones' expects @name"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        t if t.starts_with("field:") => {
                            field = Some(t["field:".len()..].to_string());
                            i += 1;
                        }
                        "stats" => {
                            let csv = toks
                                .get(i + 1)
                                .ok_or_else(|| schema_err("zonal_stats: 'stats' expects a comma list"))?;
                            let list: Vec<String> = csv.split(',').map(|s| s.trim().to_string()).collect();
                            for s in &list {
                                if !["mean", "count", "sum", "min", "max"].contains(&s.as_str()) {
                                    return Err(schema_err(format!("zonal_stats: unknown stat '{s}'")));
                                }
                            }
                            stats = Some(list);
                            i += 2;
                        }
                        t if t.starts_with("band:") => {
                            band = Some(t["band:".len()..].to_string());
                            i += 1;
                        }
                        "as" => {
                            as_name = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("'as' expects a semantic name"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        other => return Err(schema_err(format!("zonal_stats: unexpected token '{other}'"))),
                    }
                }
                let zones = zones.ok_or_else(|| schema_err("zonal_stats expects 'zones @name'"))?;
                let field = field.ok_or_else(|| schema_err("zonal_stats expects field:<name>"))?;
                let stats = stats.ok_or_else(|| schema_err("zonal_stats expects 'stats <list>'"))?;
                Stage::ZonalStats { zones, field, stats, band, as_name }
            }
            "export" => {
                if idx != raw.len() - 1 {
                    return Err(schema_err("export is only legal as the last stage"));
                }
                let mut to = None;
                let mut format = None;
                let mut i = 1;
                while i < toks.len() {
                    match toks[i] {
                        "to" => {
                            to = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("export: 'to' expects a path"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        "format" => {
                            format = Some(
                                toks.get(i + 1)
                                    .ok_or_else(|| schema_err("export: 'format' expects gpkg|fgb|geojson"))?
                                    .to_string(),
                            );
                            i += 2;
                        }
                        other => return Err(schema_err(format!("export: unexpected token '{other}'"))),
                    }
                }
                let to = to.ok_or_else(|| schema_err("export expects 'to <path>'"))?;
                Stage::Export { to, format }
            }
            other => return Err(schema_err(format!("unknown stage verb '{other}' in the Geo-Pipe subset"))),
        };
        stages.push(stage);
    }
    if !matches!(stages.first(), Some(Stage::Load { .. })) {
        return Err(schema_err("a pipe must start with load @name"));
    }
    Ok(Pipe { stages, text: text.to_string() })
}

fn parse_as(toks: &[&str]) -> KResult<Option<String>> {
    if toks.is_empty() {
        return Ok(None);
    }
    if toks[0] == "as" && toks.len() == 2 {
        return Ok(Some(toks[1].to_string()));
    }
    Err(schema_err(format!("unexpected trailing tokens: {}", toks.join(" "))))
}
