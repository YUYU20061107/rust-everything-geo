use crate::{number, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub struct Row {
    pub id: String,
    pub check: bool,
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
    pub h: f64,
}

// One physical line per record; quoted fields may contain commas and doubled quotes.
fn fields(line: &str) -> Res<Vec<String>> {
    let mut chars = line.chars().peekable();
    let mut values = Vec::new();
    if line.chars().any(char::is_control) {
        return Err("control character in record".into());
    }
    loop {
        if values.len() >= 8 {
            return Err("too many columns".into());
        }
        let mut field = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next() {
                    Some('"') if chars.peek() == Some(&'"') => {
                        chars.next();
                        field.push('"')
                    }
                    Some('"') => break,
                    Some(c) => field.push(c),
                    None => return Err("unclosed quoted field; multiline CSV not supported".into()),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                if c == '"' {
                    return Err("quote in unquoted field".into());
                }
                field.push(c);
                chars.next();
            }
        }
        values.push(field);
        match chars.next() {
            None => break,
            Some(',') => (),
            _ => return Err("characters after closing quote".into()),
        }
    }
    if values.len() != 8 {
        return Err("expected eight fields".into());
    }
    Ok(values)
}

pub fn read(file: &Path) -> Res<Vec<Row>> {
    let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(&text).lines();
    let names = [
        "id", "role", "ref_x", "ref_y", "ref_z", "est_x", "est_y", "est_z",
    ];
    if fields(lines.next().ok_or("missing header")?)? != names {
        return Err(format!("required header: {}", names.join(",")));
    }
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    let mut refs = BTreeMap::new();
    for (n, line) in lines.enumerate() {
        let line_no = n + 2;
        let mut parse = || -> Res<Row> {
            let f = fields(line)?;
            if f[0].trim().is_empty() || f[0].trim() != f[0] {
                return Err("empty or padded id".into());
            }
            if !ids.insert(f[0].clone()) {
                return Err("duplicate id across input".into());
            }
            let check = match f[1].as_str() {
                "check" => true,
                "control" => false,
                _ => return Err("role must be control or check".into()),
            };
            let mut v = [0.; 6];
            for (i, value) in v.iter_mut().enumerate() {
                *value = number(&f[i + 2], names[i + 2])?
            }
            let [x, y, z, a, b, c] = v;
            let key = [x, y, z].map(|q| if q == 0. { 0 } else { q.to_bits() });
            if let Some((prior, role)) = refs.insert(key, (line_no, check)) {
                if role != check {
                    return Err(format!(
                        "same reference XYZ appears in both roles (line {prior})"
                    ));
                }
                return Err(format!(
                    "duplicate reference XYZ (line {prior}); pre-aggregate repeated measurements"
                ));
            }
            let (dx, dy, dz) = (a - x, b - y, c - z);
            let h = dx.hypot(dy);
            if !h.is_finite() || !dz.is_finite() {
                return Err("residual overflows; check coordinates".into());
            }
            Ok(Row {
                id: f[0].clone(),
                check,
                dx,
                dy,
                dz,
                h,
            })
        };
        rows.push(parse().map_err(|e| format!("line {line_no}: {e}"))?);
    }
    if rows.is_empty() {
        return Err("no data rows".into());
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}
