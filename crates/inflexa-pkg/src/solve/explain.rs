use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::{PkgError, Result};
use crate::solve::result::{ConflictRoot, Requirement, SolveConflict};

/// A direct requirement of the root of a solve: a project requirement by its index, or an
/// unused catalog package by its name.
#[derive(Debug, Clone)]
pub(crate) enum RootItem<N> {
    Project(usize),
    Base(N),
}

/// A minimal subset of the candidates that cannot solve with `fixed`, the derivation that the
/// solver gives for it, and the count of solves that the search used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Explanation<T> {
    pub set: Vec<T>,
    pub derivation: String,
    pub solves: usize,
}

/// Finds a minimal subset `C` of `candidates` such that `fixed + C` cannot solve (QuickXplain,
/// Junker 2004). `solve` returns `Ok(None)` when its requirements solve, `Ok(Some(derivation))`
/// when they cannot, and `Err` on an operational failure, which stops the search.
///
/// The caller knows that `fixed + candidates` cannot solve. Minimality holds because one more
/// requirement never makes a failed solve succeed. `C` keeps the order of `candidates`.
pub(crate) async fn explain<T: Clone>(
    fixed: &[T],
    candidates: &[T],
    solve: &impl AsyncFn(&[T]) -> Result<Option<String>>,
) -> Result<Explanation<T>> {
    let solves = AtomicUsize::new(0);
    let solve = async |items: &[T]| {
        solves.fetch_add(1, Ordering::Relaxed);
        solve(items).await
    };
    let mut chosen = if solve(fixed).await?.is_some() {
        Vec::new()
    } else {
        let all: Vec<usize> = (0..candidates.len()).collect();
        quick_xplain(fixed, candidates, &[], false, &all, &solve).await?
    };
    chosen.sort_unstable();
    let set: Vec<T> = chosen.iter().map(|&i| candidates[i].clone()).collect();
    let trial = with(fixed, candidates, &chosen);
    let Some(derivation) = solve(&trial).await? else {
        return Err(PkgError::Solve(
            "a failed solve succeeded when it ran again; the solver is not deterministic"
                .to_string(),
        ));
    };
    Ok(Explanation {
        set,
        derivation,
        solves: solves.into_inner(),
    })
}

/// The conflict of a failed solve, or the operational error that stopped its explanation.
pub(crate) async fn explain_conflict<T: Clone>(
    root: ConflictRoot,
    fixed: &[T],
    candidates: &[T],
    solve: &impl AsyncFn(&[T]) -> Result<Option<String>>,
    requirement: impl Fn(&T) -> Requirement,
) -> PkgError {
    match explain(fixed, candidates, solve).await {
        Ok(explanation) => PkgError::Conflict(Box::new(SolveConflict::new(
            root,
            explanation.set.iter().map(requirement).collect(),
            explanation.derivation,
        ))),
        Err(err) => err,
    }
}

fn with<T: Clone>(fixed: &[T], candidates: &[T], indices: &[usize]) -> Vec<T> {
    let mut trial = Vec::with_capacity(fixed.len() + indices.len());
    trial.extend_from_slice(fixed);
    trial.extend(indices.iter().map(|&i| candidates[i].clone()));
    trial
}

async fn quick_xplain<T: Clone>(
    fixed: &[T],
    candidates: &[T],
    base: &[usize],
    added: bool,
    remaining: &[usize],
    solve: &impl AsyncFn(&[T]) -> Result<Option<String>>,
) -> Result<Vec<usize>> {
    if added && solve(&with(fixed, candidates, base)).await?.is_some() {
        return Ok(Vec::new());
    }
    if remaining.len() <= 1 {
        return Ok(remaining.to_vec());
    }
    let (first, second) = remaining.split_at(remaining.len() / 2);
    let base_first: Vec<usize> = base.iter().chain(first).copied().collect();
    let from_second = Box::pin(quick_xplain(
        fixed,
        candidates,
        &base_first,
        true,
        second,
        solve,
    ))
    .await?;
    let base_second: Vec<usize> = base.iter().chain(&from_second).copied().collect();
    let from_first = Box::pin(quick_xplain(
        fixed,
        candidates,
        &base_second,
        !from_second.is_empty(),
        first,
        solve,
    ))
    .await?;
    Ok(from_first.into_iter().chain(from_second).collect())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// A fake solver: a set of requirements fails when it holds each member of a conflict.
    fn fake(conflicts: &[&[u32]], items: &[u32]) -> Option<String> {
        conflicts
            .iter()
            .find(|conflict| conflict.iter().all(|member| items.contains(member)))
            .map(|conflict| format!("conflict {conflict:?}"))
    }

    fn run(fixed: &[u32], candidates: &[u32], conflicts: &[&[u32]]) -> Explanation<u32> {
        let calls = Cell::new(0);
        let solve = async |items: &[u32]| -> Result<Option<String>> {
            calls.set(calls.get() + 1);
            Ok(fake(conflicts, items))
        };
        let explanation = futures_util::FutureExt::now_or_never(explain(fixed, candidates, &solve))
            .expect("the fake solve never waits")
            .expect("explain");
        assert_eq!(explanation.solves, calls.get());
        explanation
    }

    #[test]
    fn finds_the_single_conflict_and_its_derivation() {
        let got = run(&[], &[1, 2, 3, 4, 5], &[&[2, 4]]);
        assert_eq!(got.set, vec![2, 4]);
        assert_eq!(got.derivation, "conflict [2, 4]");
    }

    #[test]
    fn keeps_the_order_of_the_candidates() {
        let got = run(&[], &[9, 7, 5, 3], &[&[3, 9]]);
        assert_eq!(got.set, vec![9, 3]);
    }

    #[test]
    fn result_is_minimal_when_conflicts_overlap() {
        let got = run(&[], &[1, 2, 3, 4, 5, 6], &[&[1, 2, 3], &[2, 5]]);
        let derivation = fake(&[&[1, 2, 3], &[2, 5]], &got.set).expect("the set fails");
        assert!(got.set == vec![2, 5] || got.set == vec![1, 2, 3], "{got:?}");
        for skip in 0..got.set.len() {
            let mut smaller = got.set.clone();
            smaller.remove(skip);
            assert_eq!(
                fake(&[&[1, 2, 3], &[2, 5]], &smaller),
                None,
                "not minimal: {got:?}"
            );
        }
        assert_eq!(got.derivation, derivation);
    }

    #[test]
    fn a_conflict_of_one_candidate_with_fixed() {
        let got = run(&[100], &[1, 2, 3], &[&[100, 3]]);
        assert_eq!(got.set, vec![3]);
    }

    #[test]
    fn empty_when_fixed_fails_alone() {
        let got = run(&[100], &[1, 2, 3], &[&[100]]);
        assert!(got.set.is_empty());
        assert_eq!(got.derivation, "conflict [100]");
        assert_eq!(got.solves, 2);
    }

    #[test]
    fn single_candidate() {
        let got = run(&[], &[7], &[&[7]]);
        assert_eq!(got.set, vec![7]);
    }

    #[test]
    fn solves_grow_with_log_of_the_candidates() {
        let candidates: Vec<u32> = (0..512).collect();
        let got = run(&[], &candidates, &[&[37, 400]]);
        assert_eq!(got.set, vec![37, 400]);
        assert!(got.solves <= 40, "{} solves for 512 candidates", got.solves);
    }

    #[test]
    fn solves_grow_with_log_of_the_candidates_with_a_fixed_item() {
        let candidates: Vec<u32> = (0..512).collect();
        let got = run(&[1000], &candidates, &[&[1000, 37, 400]]);
        assert_eq!(got.set, vec![37, 400]);
        assert!(got.solves <= 40, "{} solves for 512 candidates", got.solves);
        // One member: at most 2 log2(512) halves, the check of `fixed`, and the derivation.
        let got = run(&[1000], &candidates, &[&[1000, 37]]);
        assert_eq!(got.set, vec![37]);
        assert!(got.solves <= 20, "{} solves for 512 candidates", got.solves);
    }

    #[test]
    fn an_operational_error_stops_the_search() {
        let solve = async |items: &[u32]| -> Result<Option<String>> {
            if items.len() < 3 {
                Err(PkgError::Network {
                    target: "pypi".to_string(),
                    detail: "connection refused".to_string(),
                })
            } else {
                Ok(fake(&[&[1, 2]], items))
            }
        };
        let err = futures_util::FutureExt::now_or_never(explain(&[], &[1, 2, 3, 4], &solve))
            .expect("the fake solve never waits")
            .expect_err("the error must stop explain");
        assert!(matches!(err, PkgError::Network { .. }), "got: {err}");
    }

    #[test]
    fn a_set_that_solves_again_is_an_error() {
        let flips = Cell::new(0);
        let solve = async |items: &[u32]| -> Result<Option<String>> {
            flips.set(flips.get() + 1);
            if items.is_empty() || flips.get() >= 3 {
                Ok(None)
            } else {
                Ok(fake(&[&[1]], items))
            }
        };
        let err = futures_util::FutureExt::now_or_never(explain(&[], &[1, 2], &solve))
            .expect("the fake solve never waits")
            .expect_err("a non-deterministic solver must be an error");
        assert!(matches!(err, PkgError::Solve(_)), "got: {err}");
    }
}
