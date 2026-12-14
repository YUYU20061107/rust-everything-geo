use crate::{data::Row, Config, Res};
use std::fmt::Write;

// Normalize before summing or squaring so finite residuals near the f64
// limits do not automatically overflow. Compensate cancellation in Z bias.
fn mean(values: impl Iterator<Item = f64>, n: usize, scale: f64, square: bool) -> f64 {
    if scale == 0. {
        return 0.;
    }
    let mut sum: f64 = 0.;
    let mut correction = 0.;
    for v in values {
        let mut t = v / scale;
        if square {
            t *= t
        }
        let next = sum + t;
        correction += if sum.abs() >= t.abs() {
            (sum - next) + t
        } else {
            (t - next) + sum
        };
        sum = next;
    }
    let norm = ((sum + correction) / n as f64).clamp(-1., 1.);
    if square {
        norm.sqrt() * scale
    } else {
        norm * scale
    }
}

struct Metrics {
    mean: f64,
    rmse: f64,
    p95: f64,
    max: f64,
}
impl Metrics {
    fn new(mut values: Vec<f64>, rank: usize) -> Self {
        values.sort_unstable_by(f64::total_cmp);
        let n = values.len();
        let max = values[n - 1];
        Self {
            mean: mean(values.iter().copied(), n, max, false),
            rmse: mean(values.iter().copied(), n, max, true),
            p95: values[rank - 1],
            max,
        }
    }
    fn json(&self) -> String {
        format!(
            r#"{{"mean":{:?},"rmse":{:?},"p95":{:?},"max":{:?}}}"#,
            self.mean, self.rmse, self.p95, self.max
        )
    }
}

pub fn generate(config: &Config, rows: &[Row]) -> Res<(String, u8)> {
    let check = || rows.iter().filter(|row| row.check);
    let n = check().count();
    let control = rows.len() - n;
    let mut reasons = Vec::new();
    if n < config.min_check {
        reasons.push("\"INSUFFICIENT_CHECKS\"")
    }
    let metrics = if n == 0 {
        "null".to_owned()
    } else {
        // ceil(95*n/100) == n - floor(n/20), with no multiplication overflow.
        let rank = n - n / 20;
        let h = Metrics::new(check().map(|r| r.h).collect(), rank);
        let z = Metrics::new(check().map(|r| r.dz.abs()).collect(), rank);
        let bias = mean(check().map(|r| r.dz), n, z.max, false);
        if !bias.is_finite()
            || ![h.mean, h.rmse, z.mean, z.rmse]
                .iter()
                .all(|v| v.is_finite())
        {
            return Err("nonfinite check metrics".into());
        }
        if h.p95 > config.max_h {
            reasons.push("\"HORIZONTAL_P95_EXCEEDED\"")
        }
        if z.p95 > config.max_v {
            reasons.push("\"VERTICAL_P95_EXCEEDED\"")
        }
        format!(
            r#"{{"p95_rank":{rank},"horizontal_m":{},"vertical_abs_m":{},"vertical_bias_m":{bias:?}}}"#,
            h.json(),
            z.json()
        )
    };
    let pass = reasons.is_empty();
    let code = if pass { 0 } else { 1 };
    let mut text = format!(
        r#"{{"schema":"geo-loc-qc/1","frame":"{}","units":"m","residual":"estimate-reference","fit":"none","counts":{{"total":{},"control":{control},"check":{n}}},"denominator":{n},"p95_method":"nearest rank ceil(0.95*n), 1-based","metrics":{metrics},"gate":{{"min_check":{},"max_h_p95_m":{:?},"max_v_p95_m":{:?},"passed":{pass},"exit_code":{code},"reasons":[{}]}},"rows":["#,
        config.frame,
        rows.len(),
        config.min_check,
        config.max_h,
        config.max_v,
        reasons.join(",")
    );
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            text.push(',')
        }
        // Input validation already rejects control characters.
        let id = r.id.replace('\\', "\\\\").replace('"', "\\\"");
        let role = if r.check { "check" } else { "control" };
        write!(text,r#"{{"id":"{id}","role":"{role}","included":{},"dx_m":{:?},"dy_m":{:?},"dz_m":{:?},"horizontal_m":{:?},"abs_z_m":{:?}}}"#,
            r.check,r.dx,r.dy,r.dz,r.h,r.dz.abs()).map_err(|_|"could not format JSON")?;
    }
    text.push_str("]}");
    Ok((text, code))
}
