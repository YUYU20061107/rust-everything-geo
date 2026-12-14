//! Query-macro retrieval metrics. Evaluation never infers place labels from
//! coordinates, filenames, ranks, scores, or the presence of a prediction.
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::ExitCode,
};

const HELP: &str = "geo-vpr-score TRUTH.csv RANKING.csv [--k 1,5,10] [--require-judged]
Truth: query_id,candidate_id,relevance (binary 0 or 1).
Ranking: query_id,candidate_id,rank[,score] (1-based contiguous, explicit).
JSON on stdout. VPR Recall@K = fraction of positive-bearing queries with any hit
in the first K. Missing rankings are misses. Unknown candidates occupy a rank
but are not hits. Negative-only/unknown queries are excluded and reported.
--require-judged rejects any ranking pair missing from the truth file.";
type Res<T> = Result<T, String>;

#[derive(Default)]
struct Query {
    truth: BTreeMap<String, bool>,
    order: BTreeMap<u32, String>,
    candidates: BTreeSet<String>,
}
type Dataset = BTreeMap<String, Query>;

// A deliberately narrow CSV dialect: UTF-8, one record per physical line.
// Handle commas and escaped quotes in identifiers; fail on ambiguous quoting.
fn csv(line: &str) -> Res<Vec<String>> {
    let mut fields = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        let mut field = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("unclosed quote or multiline field".into()),
                    Some('"') if chars.peek() == Some(&'"') => {
                        chars.next();
                        field.push('"');
                    }
                    Some('"') => break,
                    Some(c) => field.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                if c == '"' {
                    return Err("quote inside an unquoted field".into());
                }
                chars.next();
                field.push(c);
            }
        }
        fields.push(field);
        match chars.next() {
            None => break,
            Some(',') => (),
            _ => return Err("expected comma after quoted field".into()),
        }
    }
    Ok(fields)
}

fn positive(s: &str, name: &str) -> Res<u32> {
    if s.is_empty() || !s.bytes().all(|x| x.is_ascii_digit()) {
        return Err(format!("{name} must be a positive integer"));
    }
    s.parse::<u32>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("{name} must be in 1..=4294967295"))
}

fn ingest(path: &Path, ranking: bool, strict: bool, data: &mut Dataset) -> Res<()> {
    let input = File::open(path).map_err(|e| e.to_string())?;
    let mut rows = BufReader::new(input).lines();
    let header = rows
        .next()
        .ok_or("missing CSV header")?
        .map_err(|e| e.to_string())?;
    let labels = csv(header.strip_prefix('\u{feff}').unwrap_or(&header))?;
    let fields = if !ranking && labels == ["query_id", "candidate_id", "relevance"] {
        3
    } else if ranking && labels == ["query_id", "candidate_id", "rank"] {
        3
    } else if ranking && labels == ["query_id", "candidate_id", "rank", "score"] {
        4
    } else if ranking {
        return Err("expected query_id,candidate_id,rank[,score]".into());
    } else {
        return Err("expected query_id,candidate_id,relevance".into());
    };
    for (index, line) in rows.enumerate() {
        let parse = || -> Res<()> {
            let row = csv(&line.map_err(|e| e.to_string())?)?;
            if row.len() != fields {
                return Err(format!("expected {fields} fields, found {}", row.len()));
            }
            for id in &row[..2] {
                if id.is_empty() || id.trim() != id || id.chars().any(char::is_control) {
                    return Err(
                        "IDs must be nonempty with no control characters or outer whitespace"
                            .into(),
                    );
                }
            }
            let q = data.entry(row[0].to_owned()).or_default();
            let id = &row[1];
            if ranking {
                let rank = positive(&row[2], "rank")?;
                if fields == 4 && !row[3].parse::<f64>().is_ok_and(f64::is_finite) {
                    return Err("score must be finite".into());
                }
                if strict && !q.truth.contains_key(id) {
                    return Err("unjudged ranking pair (--require-judged)".into());
                }
                if !q.candidates.insert(id.to_owned()) {
                    return Err("duplicate candidate for the same query".into());
                }
                if q.order.insert(rank, id.to_owned()).is_some() {
                    return Err("duplicate rank for the same query".into());
                }
            } else {
                let ok = match row[2].as_str() {
                    "0" => false,
                    "1" => true,
                    _ => return Err("relevance must be 0 or 1".into()),
                };
                if q.truth.insert(id.to_owned(), ok).is_some() {
                    return Err("duplicate or conflicting truth pair".into());
                }
            }
            Ok(())
        };
        parse().map_err(|e| format!("line {}: {e}", index + 2))?;
    }
    Ok(())
}

fn string(id: &str) -> String {
    // Input validation above rejects ASCII control characters.
    format!("\"{}\"", id.replace('\\', "\\\\").replace('"', "\\\""))
}
fn ratio(sum: f64, den: usize) -> String {
    if den == 0 {
        "null".into()
    } else {
        format!("{:?}", sum / den as f64)
    }
}

fn evaluate(data: &Dataset, ks: &BTreeSet<u32>, strict: bool) -> Res<String> {
    let mut count = 0_usize;
    let mut covered = 0_usize;
    let mut no_positives = 0_usize;
    let mut no_truth = 0_usize;
    let mut unjudged = 0_usize;
    let mut unjudged_scored = 0_usize;
    let mut hits: BTreeMap<u32, usize> = ks.iter().map(|&k| (k, 0)).collect();
    let mut reciprocal = 0.0;
    let mut correction = 0.0;
    let mut details = Vec::new();
    for (id, q) in data {
        // Together with rank uniqueness/positivity, max == size proves contiguity.
        if q.order
            .last_key_value()
            .is_some_and(|(&last, _)| last as usize != q.order.len())
        {
            return Err(format!(
                "query {}: ranks must be contiguous from 1",
                string(id)
            ));
        }
        let positives = q.truth.values().filter(|&&x| x).count();
        let unknown = q
            .order
            .values()
            .filter(|x| !q.truth.contains_key(*x))
            .count();
        unjudged += unknown;
        let first = q
            .order
            .iter()
            .find(|(_, cid)| q.truth.get(*cid) == Some(&true))
            .map(|(&rank, _)| rank);
        let status = if q.truth.is_empty() {
            no_truth += 1;
            "no_truth"
        } else if positives == 0 {
            no_positives += 1;
            "no_positives"
        } else {
            count += 1;
            unjudged_scored += unknown;
            if !q.order.is_empty() {
                covered += 1;
            }
            if let Some(r) = first {
                for (_, h) in hits.range_mut(r..) {
                    *h += 1;
                }
                // Kahan accumulation; missing predictions contribute exactly 0.
                let y = 1.0 / (r as f64) - correction;
                let t = reciprocal + y;
                correction = (t - reciprocal) - y;
                reciprocal = t;
                "hit"
            } else if q.order.is_empty() {
                "missing_ranking"
            } else {
                "miss"
            }
        };
        let r = first.map_or_else(|| "null".into(), |v| v.to_string());
        details.push(format!(r#"    {{"query_id":{},"status":"{status}","positive_count":{positives},"ranked_candidates":{},"unjudged_candidates":{unknown},"first_positive_rank":{r}}}"#,string(id),q.order.len()));
    }
    let format_by_k = |is_ratio: bool| {
        hits.iter()
            .map(|(k, h)| {
                let v = if is_ratio {
                    ratio(*h as f64, count)
                } else {
                    h.to_string()
                };
                format!(r#""{k}":{v}"#)
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    Ok(format!(
        r#"{{
  "schema":"geo-vpr-score/1",
  "policy":{{"positive":"relevance=1","unjudged":"{}","missing_ranking":"zero","no_positives":"excluded","mrr":"first hit over supplied ranks"}},
  "evaluated_queries":{count},
  "covered_queries":{covered},
  "missing_ranking_queries":{},
  "unscored_queries":{},
  "no_positive_queries":{no_positives},
  "no_truth_queries":{no_truth},
  "unjudged_candidates":{unjudged},
  "unjudged_candidates_on_evaluated_queries":{unjudged_scored},
  "query_coverage":{},
  "hits_at_k":{{{}}},
  "recall_at_k":{{{}}},
  "mrr":{},
  "per_query":[
{}
  ]
}}"#,
        if strict {
            "error"
        } else {
            "occupy rank; not a hit"
        },
        count - covered,
        no_truth + no_positives,
        ratio(covered as f64, count),
        format_by_k(false),
        format_by_k(true),
        ratio(reciprocal, count),
        details.join(",\n")
    ))
}

fn run() -> Res<String> {
    let mut args = env::args_os().skip(1);
    let truth = args.next().ok_or(HELP)?;
    if truth == "--help" || truth == "-h" {
        return Ok(HELP.into());
    }
    let ranking = args.next().ok_or(HELP)?;
    let mut ks = BTreeSet::new();
    let mut strict = false;
    while let Some(arg) = args.next() {
        if arg == "--require-judged" && !strict {
            strict = true;
        } else if arg == "--k" && ks.is_empty() {
            let raw = args
                .next()
                .and_then(|v| v.into_string().ok())
                .ok_or("--k requires comma-separated integers")?;
            for value in raw.split(',') {
                if !ks.insert(positive(value, "K")?) {
                    return Err("duplicate K".into());
                }
            }
        } else {
            return Err(format!(
                "unknown or repeated option {}",
                arg.to_string_lossy()
            ));
        }
    }
    if ks.is_empty() {
        ks.extend([1, 5, 10]);
    }
    let mut data = Dataset::new();
    ingest(Path::new(&truth), false, strict, &mut data).map_err(|e| format!("truth: {e}"))?;
    ingest(Path::new(&ranking), true, strict, &mut data).map_err(|e| format!("ranking: {e}"))?;
    evaluate(&data, &ks, strict)
}
fn main() -> ExitCode {
    match run().and_then(|s| writeln!(io::stdout().lock(), "{s}").map_err(|e| e.to_string())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("geo-vpr-score: {e}");
            ExitCode::from(2)
        }
    }
}
