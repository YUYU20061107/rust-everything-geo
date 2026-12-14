//! UTF-8 CSV, one record per physical line. Escape embedded quotes by doubling.
use crate::{Point, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
};

pub struct Data {
    pub rows: Vec<Point>,
    pub splits: BTreeMap<String, usize>,
    pub group_column: Option<String>,
    pub missing_group_rows: usize,
}

fn cells(line: &str) -> Res<Vec<String>> {
    if line.chars().any(|c| c.is_control() && c != '\t') {
        return Err("control character or unsupported line ending".into());
    }
    let mut it = line.chars().peekable();
    let mut values = vec![];
    loop {
        let mut value = String::new();
        if it.peek() == Some(&'"') {
            it.next();
            loop {
                match it.next() {
                    Some('"') if it.peek() == Some(&'"') => {
                        it.next();
                        value.push('"');
                    }
                    Some('"') => break,
                    Some(c) => value.push(c),
                    None => return Err("unclosed quote; multiline CSV is not supported".into()),
                }
            }
        } else {
            while let Some(&c) = it.peek() {
                if c == ',' {
                    break;
                }
                if c == '"' {
                    return Err("quote inside an unquoted value".into());
                }
                value.push(c);
                it.next();
            }
        }
        values.push(value.trim().to_owned());
        match it.next() {
            Some(',') => {}
            None => break,
            _ => return Err("characters after closing quote".into()),
        }
    }
    Ok(values)
}

fn coordinate(s: &str, limit: f64, label: &str) -> Res<f64> {
    let x = s.parse::<f64>().map_err(|_| format!("invalid {label}"))?;
    if !x.is_finite() || x.abs() > limit {
        return Err(format!("{label} must be finite in [-{limit}, {limit}]"));
    }
    Ok(x)
}

pub fn parse(path: &Path) -> Res<Data> {
    let mut lines =
        BufReader::new(File::open(path).map_err(|e| format!("cannot open CSV: {e}"))?).lines();
    let header = lines
        .next()
        .ok_or("empty input")?
        .map_err(|e| format!("header: {e}"))?;
    let header = cells(header.trim_start_matches('\u{feff}'))?;
    if header.iter().any(String::is_empty)
        || header.iter().collect::<BTreeSet<_>>().len() != header.len()
    {
        return Err("empty or duplicate CSV column name".into());
    }
    let column = |key: &str| {
        header
            .iter()
            .position(|x| x == key)
            .ok_or_else(|| format!("missing column {key}"))
    };
    let (id, split, lat, lon) = (
        column("id")?,
        column("split")?,
        column("lat")?,
        column("lon")?,
    );
    let mut group = None;
    for (i, name) in header.iter().enumerate() {
        if matches!(name.as_str(), "group" | "group_id" | "route" | "route_id")
            && group.replace(i).is_some()
        {
            return Err("ambiguous grouping: include only one group or route column".into());
        }
    }
    let mut ids = BTreeSet::new();
    let mut data = Data {
        rows: vec![],
        splits: BTreeMap::new(),
        group_column: group.map(|i| header[i].clone()),
        missing_group_rows: 0,
    };
    for (i, raw) in lines.enumerate() {
        let read = || -> Res<Point> {
            let row = cells(&raw.map_err(|e| e.to_string())?)?;
            if row.len() != header.len() {
                return Err("wrong number of columns".into());
            }
            if row[id].is_empty() || row[split].is_empty() {
                return Err("blank id or split".into());
            }
            if !ids.insert(row[id].clone()) {
                return Err("duplicate id".into());
            }
            let lat = coordinate(&row[lat], 90., "lat")?;
            let lon = coordinate(&row[lon], 180., "lon")?;
            let g = group.map(|idx| row[idx].clone()).filter(|s| !s.is_empty());
            Ok(Point::new(row[id].clone(), row[split].clone(), lat, lon, g))
        };
        let point = read().map_err(|e| format!("line {}: {e}", i + 2))?;
        *data.splits.entry(point.split.clone()).or_default() += 1;
        data.missing_group_rows += usize::from(point.group.is_none());
        data.rows.push(point);
    }
    if data.splits.len() < 2 {
        return Err("need at least two nonempty splits".into());
    }
    data.rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(data)
}
