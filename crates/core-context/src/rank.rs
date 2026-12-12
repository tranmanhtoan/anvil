//! File graph and personalized PageRank.

use std::collections::BTreeMap;

use crate::extract::FileSymbols;

/// A name defined in more files than this is too generic (`new`, `main`) to imply a link.
const MAX_DEFINERS: usize = 5;
const DAMPING: f64 = 0.85;
const ITERATIONS: usize = 50;
/// Share of the teleport probability that goes to the focus files when there are any.
const FOCUS_WEIGHT: f64 = 0.8;

/// Distinctive names (snake_case, camelCase, or 8+ chars) say more about a real dependency than
/// short common words like `status` or `name`.
fn name_weight(name: &str) -> f64 {
    let inner_upper = name.chars().skip(1).any(|c| c.is_ascii_uppercase());
    if name.contains('_') || inner_upper || name.len() >= 8 {
        4.0
    } else {
        1.0
    }
}

/// `edges[i]` = `(j, weight)`: file `i` references names defined in file `j`.
pub fn build_edges(files: &[&FileSymbols]) -> Vec<Vec<(usize, f64)>> {
    let mut definers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        for d in &f.defs {
            let list = definers.entry(d.name.as_str()).or_default();
            if list.last() != Some(&i) {
                list.push(i);
            }
        }
    }
    let mut edges = vec![Vec::new(); files.len()];
    for (i, f) in files.iter().enumerate() {
        let mut weights: BTreeMap<usize, f64> = BTreeMap::new();
        for (name, count) in &f.refs {
            let Some(targets) = definers.get(name.as_str()) else {
                continue;
            };
            if targets.len() > MAX_DEFINERS {
                continue;
            }
            for &j in targets.iter().filter(|&&j| j != i) {
                *weights.entry(j).or_insert(0.0) +=
                    name_weight(name) * f64::from(*count).sqrt() / targets.len() as f64;
            }
        }
        edges[i] = weights.into_iter().collect();
    }
    edges
}

/// Ranks every file. `focus` holds indices of the files being worked on; the walk teleports
/// back to them most of the time, so files they depend on rise. Output sums to 1.
pub fn pagerank(edges: &[Vec<(usize, f64)>], focus: &[usize]) -> Vec<f64> {
    let n = edges.len();
    if n == 0 {
        return Vec::new();
    }
    let uniform = 1.0 / n as f64;
    let mut teleport = vec![uniform; n];
    if !focus.is_empty() {
        let share = FOCUS_WEIGHT / focus.len() as f64;
        for t in &mut teleport {
            *t *= 1.0 - FOCUS_WEIGHT;
        }
        for &i in focus {
            teleport[i] += share;
        }
    }
    let out_sum: Vec<f64> = edges
        .iter()
        .map(|e| e.iter().map(|(_, w)| w).sum())
        .collect();
    let mut rank = teleport.clone();
    for _ in 0..ITERATIONS {
        let mut next = vec![0.0; n];
        let mut dangling = 0.0;
        for i in 0..n {
            if out_sum[i] == 0.0 {
                dangling += rank[i];
                continue;
            }
            for &(j, w) in &edges[i] {
                next[j] += rank[i] * w / out_sum[i];
            }
        }
        for i in 0..n {
            next[i] = DAMPING * (next[i] + dangling * teleport[i]) + (1.0 - DAMPING) * teleport[i];
        }
        rank = next;
    }
    rank
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Lang, extract};

    fn syms(src: &str) -> FileSymbols {
        extract(Lang::Rust, src).unwrap()
    }

    #[test]
    fn most_referenced_file_ranks_first_and_ranks_sum_to_one() {
        let core = syms("pub fn shared_helper() {}\n");
        let a = syms("fn use_a() { shared_helper(); }\n");
        let b = syms("fn use_b() { shared_helper(); }\n");
        let edges = build_edges(&[&a, &b, &core]);
        let r = pagerank(&edges, &[]);
        assert!(r[2] > r[0] && r[2] > r[1]);
        assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn focus_pulls_rank_towards_its_dependencies() {
        let lib_a = syms("pub fn alpha_fn() {}\n");
        let lib_b = syms("pub fn beta_fn() {}\n");
        let user_a = syms("fn go() { alpha_fn(); }\n");
        let user_b = syms("fn go2() { beta_fn(); }\n");
        let edges = build_edges(&[&lib_a, &lib_b, &user_a, &user_b]);
        let r = pagerank(&edges, &[2]);
        assert!(
            r[0] > r[1],
            "dependency of the focus file should outrank the other: {r:?}"
        );
    }

    #[test]
    fn generic_names_defined_everywhere_create_no_edges() {
        let files: Vec<FileSymbols> = (0..6)
            .map(|_| syms("pub fn new_thing() {}\nfn x() { new_thing(); }\n"))
            .collect();
        let refs: Vec<&FileSymbols> = files.iter().collect();
        assert!(build_edges(&refs).iter().all(Vec::is_empty));
    }
}
