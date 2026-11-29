//! Evaluate ranked repository retrieval against labeled JSON Lines queries.
use crate::{library, store::Db};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    time::Instant,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Case {
    query: String,
    expect: BTreeSet<String>,
    #[serde(default = "ungrouped")]
    group: String,
}

fn ungrouped() -> String {
    "ungrouped".into()
}

#[derive(Deserialize, Serialize)]
struct Measured {
    #[serde(flatten)]
    case: Case,
    first_rank: Option<usize>,
    recall_at_5: f64,
    latency_ms: f64,
}

fn score<'a>(
    ranked: impl Iterator<Item = &'a str>,
    expected: &BTreeSet<String>,
) -> (f64, Option<usize>) {
    let mut hits = 0;
    let mut first = None;
    for (rank, name) in ranked.take(100).enumerate() {
        if expected.contains(&name.to_ascii_lowercase()) {
            hits += usize::from(rank < 5);
            first.get_or_insert(rank + 1);
        }
    }
    (hits as f64 / expected.len() as f64, first)
}

fn metrics(rows: &[&Measured]) -> Value {
    let count = rows.len();
    let mut times: Vec<_> = rows.iter().map(|row| row.latency_ms).collect();
    times.sort_by(f64::total_cmp);
    json!({"queries":count, "recall_at_5":rows.iter().map(|row|row.recall_at_5).sum::<f64>() / count as f64,
        "mrr_at_100":rows.iter().filter_map(|row|row.first_rank).map(|rank|1.0/rank as f64).sum::<f64>() / count as f64,
        "latency_p50_ms":times[count.div_ceil(2)-1],"latency_p95_ms":times[(count*95).div_ceil(100)-1]})
}

fn report(rows: &[Measured], baseline: Option<Vec<Measured>>) -> Result<Value> {
    ensure!(!rows.is_empty(), "评测文件没有问题");
    let mut groups = BTreeMap::<&str, Vec<&Measured>>::new();
    for row in rows {
        groups.entry(&row.case.group).or_default().push(row);
    }
    let mut result = metrics(&rows.iter().collect::<Vec<_>>());
    result["groups"] = json!(
        groups
            .into_iter()
            .map(|(group, rows)| (group, metrics(&rows)))
            .collect::<BTreeMap<_, _>>()
    );
    result["cases"] = json!(rows);
    if let Some(baseline) = baseline {
        let mut previous = BTreeMap::new();
        for row in baseline {
            let key = (row.case.group, row.case.query, row.case.expect);
            previous
                .entry(key)
                .or_insert_with(std::collections::VecDeque::new)
                .push_back((row.first_rank, row.recall_at_5));
        }
        let mut regressions = Vec::new();
        for row in rows {
            let case = &row.case;
            let before = previous
                .get_mut(&(case.group.clone(), case.query.clone(), case.expect.clone()))
                .and_then(|items| items.pop_front())
                .context("基线的问题、分组或预期仓库与本次评测不同")?;
            if row.first_rank.unwrap_or(101) > before.0.unwrap_or(101) || row.recall_at_5 < before.1
            {
                regressions.push(json!({"group":case.group,"query":case.query,"expect":case.expect,
                    "before_rank":before.0,"after_rank":row.first_rank,"before_recall_at_5":before.1,"after_recall_at_5":row.recall_at_5}));
            }
        }
        ensure!(
            previous.values().all(|items| items.is_empty()),
            "基线包含本次评测没有的问题"
        );
        result["regressions"] = json!(regressions);
    }
    Ok(result)
}

pub(crate) fn run(db: &mut Db, path: &Path, baseline: Option<&Path>) -> Result<()> {
    #[derive(Deserialize)]
    struct Baseline {
        cases: Vec<Measured>,
    }
    let baseline = baseline
        .map(|path| -> Result<_> {
            let reader = BufReader::new(File::open(path).context("无法打开评测基线")?);
            Ok(serde_json::from_reader::<_, Baseline>(reader)
                .context("评测基线需要包含逐题结果的 eval JSON 报告")?
                .cases)
        })
        .transpose()?;
    let reader = BufReader::new(File::open(path).context("无法打开评测问题文件")?);
    let mut cases = Vec::new();
    for (i, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let mut case: Case =
            serde_json::from_str(&line).with_context(|| format!("评测文件第 {} 行", i + 1))?;
        let query = library::Query {
            query: case.query.clone(),
            filter: Default::default(),
            limit: Some(100),
        };
        query
            .validate()
            .with_context(|| format!("评测文件第 {} 行", i + 1))?;
        case.group = case.group.trim().to_owned();
        ensure!(!case.group.is_empty(), "评测文件第 {} 行的分组为空", i + 1);
        case.expect = case
            .expect
            .into_iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .collect();
        ensure!(
            !case.expect.is_empty()
                && case.expect.iter().all(|name| {
                    name.split_once('/').is_some_and(|(owner, repo)| {
                        !owner.is_empty() && !repo.is_empty() && !repo.contains('/')
                    })
                }),
            "评测文件第 {} 行需要至少一个 owner/repo",
            i + 1
        );
        cases.push((query, case));
    }
    ensure!(!cases.is_empty(), "评测文件没有问题");
    let mut measured = Vec::new();
    for (query, case) in cases {
        let started = Instant::now();
        let rows = library::search_published(db, &query)
            .with_context(|| format!("评测检索失败（{}）", query.query))?;
        let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        let (recall_at_5, first_rank) = score(
            rows.iter().map(|repo| repo.full_name.as_str()),
            &case.expect,
        );
        measured.push(Measured {
            case,
            recall_at_5,
            first_rank,
            latency_ms,
        });
    }
    println!("{}", report(&measured, baseline)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_all_expected_repositories_and_caps_reciprocal_rank() {
        let expected = BTreeSet::from(["owner/one".to_owned(), "owner/two".to_owned()]);
        let ranked = ["a/a", "OWNER/ONE", "b/b", "c/c", "d/d", "owner/two"];
        assert_eq!(score(ranked.into_iter(), &expected), (0.5, Some(2)));
        let late = std::iter::repeat_n("miss/miss", 100).chain(["owner/one"]);
        assert_eq!(score(late, &expected), (0.0, None));
    }

    #[test]
    fn compares_groups_by_case_not_file_order() -> Result<()> {
        let sample = |query: &str, rank| Measured {
            case: Case {
                query: query.into(),
                group: query.into(),
                expect: BTreeSet::from(["a/b".into()]),
            },
            first_rank: rank,
            recall_at_5: f64::from(rank.is_some_and(|n| n <= 5)),
            latency_ms: 1.0,
        };
        let old = vec![sample("exact", Some(1)), sample("中文", Some(2))];
        let old: Vec<Measured> = serde_json::from_value(report(&old, None)?["cases"].clone())?;
        let current = vec![sample("中文", None), sample("exact", Some(1))];
        let result = report(&current, Some(old))?;
        assert_eq!(result["groups"]["中文"]["recall_at_5"], 0.0);
        assert_eq!(result["mrr_at_100"], 0.5);
        assert_eq!(result["regressions"][0]["before_rank"], 2);
        assert!(result["regressions"][0]["after_rank"].is_null());
        assert!(report(&current, Some(vec![sample("different", None)])).is_err());
        Ok(())
    }
}
