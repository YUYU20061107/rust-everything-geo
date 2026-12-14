use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
const GT: &str = "query_id,candidate_id,relevance\n";
const RN: &str = "query_id,candidate_id,rank\n";
const SC: &str = "query_id,candidate_id,rank,score\n";
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Files(PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn run(truth: &str, ranking: &str, options: &[&str]) -> Output {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!(
        "score-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let dir = Files(dir);
    let gt = dir.0.join("gt.csv");
    let rank = dir.0.join("rank.csv");
    fs::write(&gt, truth).unwrap();
    fs::write(&rank, ranking).unwrap();
    Command::new(env!("CARGO_BIN_EXE_geo-vpr-score"))
        .args([gt, rank])
        .args(options)
        .output()
        .unwrap()
}
fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty());
    String::from_utf8(out.stdout).unwrap()
}
fn rejected(out: Output, reason: &str) {
    assert_eq!(out.status.code(), Some(2), "{:?}", out);
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(reason),
        "{:?}",
        out
    );
}
#[test]
fn published_fixture() {
    let r = ok(Command::new(env!("CARGO_BIN_EXE_geo-vpr-score"))
        .args(["fixtures/truth.csv", "fixtures/ranking.csv"])
        .output()
        .unwrap());
    assert_eq!(r, include_str!("../fixtures/expected.json"));
    // Manually derived: first hits [1,2,miss,miss], covered 3 of 4.
    for part in [
        r#""evaluated_queries":4"#,
        r#""unscored_queries":2"#,
        r#""query_coverage":0.75"#,
        r#""recall_at_k":{"1":0.25,"5":0.5,"10":0.5}"#,
        r#""mrr":0.375"#,
    ] {
        assert!(r.contains(part));
    }
}
#[test]
fn any_positive_one_vote_per_query_and_no_renumbering() {
    let g = format!("{GT}a,p1,1\na,p2,1\nb,p,1\nb,n,0\n");
    let r = format!("{RN}a,p2,3\nb,n,1\na,u,1\na,p1,2\n");
    let result = ok(run(&g, &r, &["--k", "3,1,2"]));
    assert!(result.contains(r#""hits_at_k":{"1":0,"2":1,"3":1}"#));
    assert!(result.contains(r#""mrr":0.25"#));
    assert!(result.contains(r#""unjudged_candidates_on_evaluated_queries":1"#));
    assert!(result.contains(r#""query_coverage":1.0"#));
    rejected(run(&g, &r, &["--require-judged"]), "unjudged");
}
#[test]
fn miss_vs_unscored_and_empty_set() {
    let empty = ok(run(GT, RN, &[]));
    for key in [
        r#""mrr":null"#,
        r#""query_coverage":null"#,
        r#""recall_at_k":{"1":null,"5":null,"10":null}"#,
    ] {
        assert!(empty.contains(key));
    }
    let r = ok(run(
        &format!("{GT}a,neg,0\n"),
        &format!("{RN}b,other,1\n"),
        &[],
    ));
    for key in [
        r#""unscored_queries":2"#,
        r#""no_positive_queries":1"#,
        r#""no_truth_queries":1"#,
        r#""mrr":null"#,
    ] {
        assert!(r.contains(key));
    }
    let m = ok(run(&format!("{GT}a,p,1\n"), RN, &["--require-judged"]));
    assert!(m.contains(r#""query_coverage":0.0"#));
    assert!(m.contains(r#""mrr":0.0"#));
    assert!(m.contains(r#""status":"missing_ranking""#));
}
#[test]
fn score_ties_and_order_have_no_effect() {
    let g = format!("{GT}a,p,1\na,n,0");
    let a = ok(run(
        &g,
        &format!("{SC}a,p,2,0.9\na,n,1,0.9"),
        &["--require-judged", "--k", "1"],
    ));
    let b = ok(run(
        &g,
        &format!("{RN}a,n,1\na,p,2"),
        &["--k", "1", "--require-judged"],
    ));
    assert_eq!(a, b);
    assert!(a.contains(r#""recall_at_k":{"1":0.0}"#));
    assert!(a.contains(r#""mrr":0.5"#));
}
#[test]
fn unicode_quotes_commas_crlf_and_bom() {
    let row = "\"街区,\"\"甲\"\"\\A\",004,1\r\n";
    let a = ok(run(
        &format!("\u{feff}{GT}{row}"),
        &format!("\u{feff}{RN}{row}"),
        &[],
    ));
    assert!(a.contains(r#""query_id":"街区,\"甲\"\\A""#));
    assert!(a.contains(r#""mrr":1.0"#));
    let b = ok(run(&format!("{GT}z,004,1\n"), &format!("{RN}z,4,1\n"), &[]));
    assert!(b.contains(r#""mrr":0.0"#));
}
#[test]
fn ambiguous_truth_or_ranks_fail_closed() {
    for tail in ["x,a,1\nx,a,1", "x,a,0\nx,a,1"] {
        rejected(run(&format!("{GT}{tail}"), RN, &[]), "truth pair");
    }
    for (tail, reason) in [
        ("x,a,1\nx,b,1", "duplicate rank"),
        ("x,a,1\nx,a,2", "duplicate candidate"),
        ("x,a,1\nx,b,3", "contiguous"),
        ("x,a,2", "contiguous"),
        ("x,a,0", "rank must"),
        ("x,a,-1", "rank must"),
        ("x,a,1.5", "rank must"),
        ("x,a,4294967296", "rank must"),
    ] {
        rejected(run(GT, &format!("{RN}{tail}"), &[]), reason);
    }
}
#[test]
fn invalid_numbers_and_options() {
    for value in ["NaN", "inf", "-inf", "1e999", ""] {
        rejected(run(GT, &format!("{SC}x,p,1,{value}"), &[]), "finite");
    }
    for k in ["0", "1,", "1,1", "1,01", "-2", "1.2", ""] {
        rejected(run(GT, RN, &["--k", k]), "K");
    }
    rejected(run(GT, RN, &["--k", "1", "--k", "2"]), "repeated");
    rejected(run(GT, RN, &["--bogus"]), "unknown");
}
#[test]
fn reject_malformed_csv_no_partial_results() {
    for (row, reason) in [
        ("b,good,2", "relevance"),
        ("b,,1", "IDs"),
        (" b,a,1", "IDs"),
        ("x,\"a\"b,1", "comma"),
        ("a,\"broken,1", "unclosed"),
        ("b,c\"d,1", "quote"),
        ("x,y,1,2", "expected 3"),
        ("x,\u{0000},1", "IDs"),
    ] {
        rejected(run(&format!("{GT}a,x,1\n{row}"), RN, &[]), reason);
    }
    rejected(run("not,a,header", RN, &[]), "expected");
    rejected(run(GT, "", &[]), "missing CSV");
}

// A constructed 1024-query benchmark. Four input groups (equal mass) have
// first hits at ranks 1, 2, 4 and no list. MRR = (1 + 1/2 + 1/4 + 0) / 4.
// Rows are deliberately reversed; each scored query has an additional positive.
#[test]
fn independent_macro_oracle_1024_queries() {
    let mut gt = GT.to_owned();
    let mut rank = RN.to_owned();
    for q in (0..1024).rev() {
        let pivot = [1, 2, 4, 0][q % 4];
        gt.push_str(&format!("{q},another,1\n{q},p,1\n"));
        if pivot != 0 {
            for i in (1..=8).rev() {
                if i == pivot {
                    rank.push_str(&format!("{q},p,{i}\n"));
                } else if i == 8 {
                    rank.push_str(&format!("{q},another,8\n"));
                } else {
                    gt.push_str(&format!("{q},n{i},0\n"));
                    rank.push_str(&format!("{q},n{i},{i}\n"));
                }
            }
        }
    }
    let out = ok(run(&gt, &rank, &["--k", "1,2,3,4,8", "--require-judged"]));
    assert!(out.contains(r#""hits_at_k":{"1":256,"2":512,"3":512,"4":768,"8":768}"#));
    assert!(out.contains(r#""mrr":0.4375"#));
    assert!(out.contains(r#""query_coverage":0.75"#));
    assert!(out.contains(r#""missing_ranking_queries":256"#));
    assert!(out.contains(r#""unjudged_candidates":0"#));
}
