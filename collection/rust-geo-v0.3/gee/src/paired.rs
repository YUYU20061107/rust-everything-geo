//! Select a measured pair, not two independently synthesized values.
use crate::{midpoint, Grid, Raster, Res, Scene, ND};
use std::path::Path;

#[derive(Clone, Copy)]
struct Observation {
    index: u32,
    a: f64,
    b: f64,
}

// Keep the input order intact while finding coordinatewise medians.
// Distances are measured in raw units with no per-band rescaling.
fn nearest(obs: &[Observation], scratch: &mut Vec<f64>) -> Res<Observation> {
    // For exactly two observations each distance to their midpoint is
    // mathematically equal; floating-point rounding must not break that tie.
    if obs.len() <= 2 {
        if obs[0].a == ND || obs[0].b == ND {
            return Err("Observed spectrum collides with output NoData".into());
        }
        return Ok(obs[0]);
    }
    scratch.clear();
    scratch.extend(obs.iter().map(|o| o.a));
    let a = midpoint(scratch);
    scratch.clear();
    scratch.extend(obs.iter().map(|o| o.b));
    let b = midpoint(scratch);
    let mut winner = obs[0];
    let mut best = f64::INFINITY;
    for o in obs {
        let distance = (o.a - a).hypot(o.b - b);
        if distance < best {
            best = distance;
            winner = *o;
        }
    }
    if !best.is_finite() {
        return Err("Distance overflow: rescale input bands".into());
    }
    if winner.a == ND || winner.b == ND {
        return Err("Observed spectrum collides with output NoData".into());
    }
    Ok(winner)
}

pub fn compose(
    scenes: &[Scene],
    g: &Grid,
    out: &Path,
    prov: &Path,
    labels: [&str; 2],
    tie_by_id: bool,
) -> Res<(u64, u64)> {
    if scenes.len() > u32::MAX as usize {
        return Err("Too many scenes for UInt32 provenance".into());
    }
    let dst = Raster::spectrum(out, g, labels)?;
    let provenance = Raster::provenance(prov, g)?;
    let w = g.w as usize;
    let mut a = vec![0.; w];
    let mut b = vec![0.; w];
    let mut qa = vec![0.; w];
    let mut indices = vec![0.; w];
    let mut counts = vec![0.; w];
    let mut mask = vec![0; w];
    let mut observations = vec![Vec::new(); w];
    let mut scratch = Vec::with_capacity(scenes.len());
    let (mut valid, mut samples) = (0u64, 0u64);
    let mut order: Vec<_> = (0..scenes.len()).collect();
    if tie_by_id {
        order.sort_by_key(|&i| &scenes[i].id);
    }
    for y in 0..g.h {
        for &i in &order {
            let scene = &scenes[i];
            scene.data.read(y, &mut a, &mut mask)?;
            scene
                .paired
                .as_ref()
                .ok_or("Missing paired asset")?
                .read(y, &mut b, &mut mask)?;
            scene.scl.read(y, &mut qa, &mut mask)?;
            for x in 0..w {
                if a[x].is_finite() && b[x].is_finite() && [4., 5., 6.].contains(&qa[x]) {
                    observations[x].push(Observation {
                        index: (i + 1) as u32,
                        a: a[x],
                        b: b[x],
                    });
                    samples += 1;
                }
            }
        }
        for (x, obs) in observations.iter_mut().enumerate() {
            counts[x] = obs.len() as f64;
            let selected = if obs.is_empty() {
                Observation {
                    index: 0,
                    a: ND,
                    b: ND,
                }
            } else {
                valid += 1;
                nearest(obs, &mut scratch)?
            };
            a[x] = selected.a;
            b[x] = selected.b;
            indices[x] = selected.index as f64;
            obs.clear();
        }
        dst.write(1, y, &mut a)?;
        dst.write(2, y, &mut b)?;
        provenance.write(1, y, &mut indices)?;
        provenance.write(2, y, &mut counts)?;
    }
    dst.finish()?;
    provenance.finish()?;
    Ok((valid, samples))
}
