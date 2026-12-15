use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::{PkgError, Result};
use crate::solve::result::{ConflictRoot, Requirement, SolveConflict};

/// A direct requirement of the root of a solve: a project requirement by its index, a base
/// package by its name, or a base package pinned to its base version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RootItem<N> {
    Project(usize),
    Base(N),
    Pinned(N),
}

/// A project requirement without its version constraint. With `newer_than`, the constraint
/// `>newer_than` takes its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relaxed {
    pub index: usize,
    pub newer_than: Option<String>,
}

/// The solve of one ecosystem over root items.
pub(crate) trait RootSolver<N> {
    type Output;
    type Failure;

    /// Solves `items`, with the project requirement of `relaxed` relaxed. Gives
    /// `Ok(Err(failure))` when the items cannot solve, and `Err` on an operational failure.
    async fn solve(
        &self,
        items: &[RootItem<N>],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<Self::Output, Self::Failure>>;

    fn derivation(failure: Self::Failure) -> String;

    /// The text of the package name `name`.
    fn name(name: &N) -> String;

    /// The base packages whose version in `output` differs from their base version.
    fn moved_in(&self, output: &Self::Output) -> BTreeSet<N>;

    /// A pin of project requirement `index` can keep the base: the requirement has a version
    /// constraint, and it does not name a base package, whose pin would undo the request.
    fn relaxable(&self, index: usize) -> bool;

    /// The version of the package of project requirement `index` in `output`.
    fn version_in(&self, output: &Self::Output, index: usize) -> Option<String>;

    /// The project requirement on the base package `name` whose version constraint excludes
    /// the base version of `name`.
    fn excluding_request(&self, name: &N) -> Option<usize>;

    /// The derivation of the failure of `items`, or `None` when they solve.
    async fn fails(&self, items: &[RootItem<N>]) -> Result<Option<String>> {
        Ok(self.solve(items, None).await?.err().map(Self::derivation))
    }
}

/// A solver that counts the solves of `solver`.
struct Counted<'a, S> {
    solver: &'a S,
    solves: AtomicUsize,
}

impl<N, S: RootSolver<N>> RootSolver<N> for Counted<'_, S> {
    type Output = S::Output;
    type Failure = S::Failure;

    async fn solve(
        &self,
        items: &[RootItem<N>],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<Self::Output, Self::Failure>> {
        self.solves.fetch_add(1, Ordering::Relaxed);
        self.solver.solve(items, relaxed).await
    }

    fn derivation(failure: Self::Failure) -> String {
        S::derivation(failure)
    }

    fn name(name: &N) -> String {
        S::name(name)
    }

    fn moved_in(&self, output: &Self::Output) -> BTreeSet<N> {
        self.solver.moved_in(output)
    }

    fn relaxable(&self, index: usize) -> bool {
        self.solver.relaxable(index)
    }

    fn version_in(&self, output: &Self::Output, index: usize) -> Option<String> {
        self.solver.version_in(output, index)
    }

    fn excluding_request(&self, name: &N) -> Option<usize> {
        self.solver.excluding_request(name)
    }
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

/// The explanation of one move, and the version of the single project requirement of
/// `needed_by` that keeps the base version of each package that it forced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveExplanation<N> {
    pub moved: N,
    pub explanation: Explanation<RootItem<N>>,
    pub pin: Option<(usize, String)>,
}

/// The result of the two passes over a set of base packages.
pub(crate) enum Settled<O, F, N> {
    Solved {
        output: O,
        moves: Vec<MoveExplanation<N>>,
    },
    NoSolution(F),
}

/// Solves the `project` requirements with the `base` packages in two passes, and explains each
/// move. `unused` are the base packages with no project requirement, a subset of `base`.
///
/// - A base package whose project requirement excludes its base version moves by the request.
///   No pass pins it, and its move names that requirement.
/// - Pass 1 pins each other base package. If it solves, only the requests move packages.
/// - Pass 2 requires the unused packages by name. If it has no solution, the result is its
///   failure.
/// - Then each base package that pass 2 moved is pinned again, in the order of `base`, and stays
///   pinned when the solve still succeeds. The packages that stay moved are an inclusion-minimal
///   set of moves, and the last solve that succeeded is the output.
///
/// Returns the result and the count of solves.
pub(crate) async fn settle<N: Clone + Ord, S: RootSolver<N>>(
    solver: &S,
    project: usize,
    base: &[N],
    unused: &[N],
) -> Result<(Settled<S::Output, S::Failure, N>, usize)> {
    debug_assert!(
        unused.iter().all(|name| base.contains(name)),
        "each unused package is a base package"
    );
    let solver = Counted {
        solver,
        solves: AtomicUsize::new(0),
    };
    let fails = async |items: &[RootItem<N>]| solver.fails(items).await;
    let project_items = || (0..project).map(RootItem::Project);

    let requested: BTreeMap<&N, usize> = base
        .iter()
        .filter_map(|name| Some((name, solver.excluding_request(name)?)))
        .collect();
    let pinnable: Vec<&N> = base
        .iter()
        .filter(|name| !requested.contains_key(name))
        .collect();
    let mut found: BTreeMap<&N, MoveExplanation<N>> = BTreeMap::new();
    for (&name, &index) in &requested {
        let items = [RootItem::Pinned(name.clone()), RootItem::Project(index)];
        let Some(derivation) = fails(&items).await? else {
            return Err(PkgError::Solve(
                "a request that excludes a base version solved with that version".to_string(),
            ));
        };
        let explanation = Explanation {
            set: vec![RootItem::Project(index)],
            derivation,
            solves: 1,
        };
        found.insert(
            name,
            MoveExplanation {
                moved: name.clone(),
                explanation,
                pin: None,
            },
        );
    }

    let pass1: Vec<RootItem<N>> = project_items()
        .chain(
            pinnable
                .iter()
                .map(|name| RootItem::Pinned((*name).clone())),
        )
        .collect();
    let pass1_failure = match solver.solve(&pass1, None).await? {
        Ok(output) => {
            reported(&solver, base, &output, &found)?;
            let moves = in_base_order(base, found);
            return Ok((
                Settled::Solved { output, moves },
                solver.solves.into_inner(),
            ));
        }
        Err(failure) => failure,
    };
    if pinnable.is_empty() {
        // Each unused package is pinnable, thus pass 2 has the same items as pass 1.
        return Ok((
            Settled::NoSolution(pass1_failure),
            solver.solves.into_inner(),
        ));
    }
    let pass2: Vec<RootItem<N>> = project_items()
        .chain(unused.iter().cloned().map(RootItem::Base))
        .collect();
    let mut output = match solver.solve(&pass2, None).await? {
        Ok(output) => output,
        Err(failure) => return Ok((Settled::NoSolution(failure), solver.solves.into_inner())),
    };

    let unused_set: BTreeSet<&N> = unused.iter().collect();
    let first_moves = solver.moved_in(&output);
    let candidates: Vec<&N> = pinnable
        .iter()
        .copied()
        .filter(|n| first_moves.contains(n))
        .collect();
    let mut kept: BTreeSet<&N> = pinnable
        .iter()
        .copied()
        .filter(|n| !first_moves.contains(n))
        .collect();
    let mut moved: Vec<&N> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        if moved.is_empty() && index + 1 == candidates.len() {
            // Each earlier candidate stays pinned, thus the trial has the items of pass 1, which
            // failed.
            moved.push(candidate);
            continue;
        }
        let by_name = moved
            .iter()
            .chain(&candidates[index + 1..])
            .filter(|n| unused_set.contains(**n))
            .map(|n| RootItem::Base((*n).clone()));
        let pinned = base
            .iter()
            .filter(|n| kept.contains(n) || n == candidate)
            .cloned()
            .map(RootItem::Pinned);
        let items: Vec<RootItem<N>> = project_items().chain(pinned).chain(by_name).collect();
        match solver.solve(&items, None).await? {
            Ok(trial) => {
                kept.insert(candidate);
                output = trial;
            }
            Err(_) => moved.push(candidate),
        }
    }

    // The project and `kept` solve, and `kept` with the pin of a moved package cannot solve
    // (more pins never make a failed solve succeed), thus each `needed_by` conflicts with it.
    let kept_items: Vec<RootItem<N>> = project_items()
        .chain(
            base.iter()
                .filter(|n| kept.contains(n))
                .cloned()
                .map(RootItem::Pinned),
        )
        .collect();
    let moved_by_name = |except: &[&N]| {
        moved
            .iter()
            .filter(|n| unused_set.contains(**n) && !except.contains(n))
            .map(|n| RootItem::Base((*n).clone()))
            .collect::<Vec<_>>()
    };
    let mut explanations = Vec::with_capacity(moved.len());
    let mut forced: BTreeMap<usize, Vec<&N>> = BTreeMap::new();
    for package in &moved {
        let mut fixed = vec![RootItem::Pinned((*package).clone())];
        fixed.extend(moved_by_name(&[package]));
        let explanation = explain(&fixed, &kept_items, &fails).await?;
        let mut project_set = explanation.set.iter().filter_map(|item| match item {
            RootItem::Project(index) => Some(*index),
            RootItem::Base(_) | RootItem::Pinned(_) => None,
        });
        if let (Some(index), None) = (project_set.next(), project_set.next())
            && solver.relaxable(index)
        {
            forced.entry(index).or_default().push(package);
        }
        explanations.push(explanation);
    }

    // For each project requirement, the relaxed plan keeps the base of each package that the
    // requirement alone forced, and the other moved packages stay free. The pin is the newest
    // version that the plan accepts: each solve asks for a version newer than the last one.
    let mut pins: BTreeMap<usize, String> = BTreeMap::new();
    for (&index, packages) in &forced {
        let items: Vec<RootItem<N>> = kept_items
            .iter()
            .cloned()
            .chain(packages.iter().map(|n| RootItem::Pinned((*n).clone())))
            .chain(moved_by_name(packages))
            .collect();
        let mut relaxed = Relaxed {
            index,
            newer_than: None,
        };
        while let Ok(solved) = solver.solve(&items, Some(&relaxed)).await? {
            let Some(version) = solver.version_in(&solved, index) else {
                break;
            };
            if relaxed.newer_than.as_ref() == Some(&version) {
                return Err(PkgError::Solve(format!(
                    "a solve for a version newer than {version} selected {version}"
                )));
            }
            relaxed.newer_than = Some(version);
        }
        if let Some(version) = relaxed.newer_than {
            pins.insert(index, version);
        }
    }

    for (package, explanation) in moved.into_iter().zip(explanations) {
        let pin = forced
            .iter()
            .find(|(_, packages)| packages.contains(&package))
            .and_then(|(index, _)| Some((*index, pins.get(index)?.clone())));
        found.insert(
            package,
            MoveExplanation {
                moved: package.clone(),
                explanation,
                pin,
            },
        );
    }
    reported(&solver, base, &output, &found)?;
    let moves = in_base_order(base, found);
    Ok((
        Settled::Solved { output, moves },
        solver.solves.into_inner(),
    ))
}

/// Gives an error when `output` moves a base package that `found` does not report. Each pin
/// keeps its package at the base version, thus only a pin that admits another version, or a
/// solver that does not obey a pin, gives this error.
fn reported<N: Ord, S: RootSolver<N>>(
    solver: &S,
    base: &[N],
    output: &S::Output,
    found: &BTreeMap<&N, MoveExplanation<N>>,
) -> Result<()> {
    let silent: Vec<String> = solver
        .moved_in(output)
        .iter()
        .filter(|name| base.contains(name) && !found.contains_key(name))
        .map(S::name)
        .collect();
    if silent.is_empty() {
        return Ok(());
    }
    Err(PkgError::Solve(format!(
        "the solution moves base packages that it does not report: {}",
        silent.join(", ")
    )))
}

fn in_base_order<N: Ord>(
    base: &[N],
    mut found: BTreeMap<&N, MoveExplanation<N>>,
) -> Vec<MoveExplanation<N>> {
    base.iter().filter_map(|name| found.remove(name)).collect()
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

    /// A fake solver of root items: project requirement `i` has the key `100 + i` (`200 + i` when
    /// it is relaxed), and a pinned base package its own number. A package by name never
    /// conflicts. An output is the sorted keys of its items. A relaxed solve selects the first
    /// version of `relaxed` newer than `newer_than`, and adds the key `10_000 + version`. A package
    /// of `inexact` moves also when it is pinned.
    #[derive(Default)]
    struct Fake<'a> {
        base: &'a [u32],
        conflicts: &'a [&'a [u32]],
        uv_moves: &'a [u32],
        inexact: &'a [u32],
        relaxed: &'a [(usize, &'a [u32])],
        not_relaxable: &'a [usize],
        excluding: &'a [(u32, usize)],
        network_error: bool,
        calls: Cell<usize>,
        relaxed_calls: Cell<usize>,
    }

    impl RootSolver<u32> for Fake<'_> {
        type Output = Vec<u32>;
        type Failure = String;

        async fn solve(
            &self,
            items: &[RootItem<u32>],
            relaxed: Option<&Relaxed>,
        ) -> Result<std::result::Result<Vec<u32>, String>> {
            self.calls.set(self.calls.get() + 1);
            if relaxed.is_some() {
                self.relaxed_calls.set(self.relaxed_calls.get() + 1);
            }
            if self.network_error {
                return Err(PkgError::Network {
                    target: "pypi".to_string(),
                    detail: "connection refused".to_string(),
                });
            }
            let mut keys: Vec<u32> = items
                .iter()
                .filter_map(|item| match item {
                    RootItem::Project(index) => {
                        let key = u32::try_from(*index).expect("small index");
                        Some(if relaxed.is_some_and(|r| r.index == *index) {
                            200 + key
                        } else {
                            100 + key
                        })
                    }
                    RootItem::Pinned(name) => Some(*name),
                    RootItem::Base(_) => None,
                })
                .collect();
            keys.sort_unstable();
            if let Some(derivation) = fake(self.conflicts, &keys) {
                return Ok(Err(derivation));
            }
            if let Some(relaxed) = relaxed {
                let newer_than: Option<u32> = relaxed
                    .newer_than
                    .as_ref()
                    .map(|version| version.parse().expect("a fake version"));
                let Some(version) = self
                    .relaxed
                    .iter()
                    .filter(|(index, _)| *index == relaxed.index)
                    .flat_map(|(_, versions)| versions.iter().copied())
                    .find(|version| newer_than.is_none_or(|newer| *version > newer))
                else {
                    return Ok(Err("no newer version".to_string()));
                };
                keys.push(10_000 + version);
            }
            Ok(Ok(keys))
        }

        fn derivation(failure: String) -> String {
            failure
        }

        fn name(name: &u32) -> String {
            name.to_string()
        }

        fn moved_in(&self, keys: &Vec<u32>) -> BTreeSet<u32> {
            let moved: BTreeSet<u32> = if keys.iter().all(|key| *key >= 100) {
                self.uv_moves.iter().copied().collect()
            } else {
                self.base
                    .iter()
                    .copied()
                    .filter(|n| !keys.contains(n))
                    .collect()
            };
            moved
                .into_iter()
                .chain(self.inexact.iter().copied())
                .collect()
        }

        fn relaxable(&self, index: usize) -> bool {
            !self.not_relaxable.contains(&index)
        }

        fn version_in(&self, keys: &Vec<u32>, index: usize) -> Option<String> {
            let key = 200 + u32::try_from(index).expect("small index");
            keys.contains(&key)
                .then(|| keys.iter().find(|key| **key >= 10_000))
                .flatten()
                .map(|key| (key - 10_000).to_string())
        }

        fn excluding_request(&self, name: &u32) -> Option<usize> {
            self.excluding
                .iter()
                .find(|(base, _)| base == name)
                .map(|(_, index)| *index)
        }
    }

    fn run_settle(
        fake: &Fake<'_>,
        project: usize,
        unused: &[u32],
    ) -> (Settled<Vec<u32>, String, u32>, usize) {
        let (settled, solves) =
            futures_util::FutureExt::now_or_never(settle(fake, project, fake.base, unused))
                .expect("the fake solve never waits")
                .expect("settle");
        assert_eq!(solves, fake.calls.get());
        (settled, solves)
    }

    fn moves(settled: &Settled<Vec<u32>, String, u32>) -> &[MoveExplanation<u32>] {
        match settled {
            Settled::Solved { moves, .. } => moves,
            Settled::NoSolution(failure) => panic!("no solution: {failure}"),
        }
    }

    #[test]
    fn pass_one_keeps_the_base_with_one_solve() {
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 200]],
            uv_moves: &[1],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[2]);
        assert!(moves(&settled).is_empty());
        assert_eq!(solves, 1);
    }

    #[test]
    fn a_move_names_its_project_requirement_and_the_pin() {
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[1, 100]],
            uv_moves: &[1],
            relaxed: &[(0, &[124])],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 2, &[1, 2, 3]);
        let got = moves(&settled);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].moved, 1);
        assert_eq!(got[0].explanation.set, vec![RootItem::Project(0)]);
        assert_eq!(got[0].pin, Some((0, "124".to_string())));
    }

    #[test]
    fn a_move_that_uv_makes_by_its_order_is_pinned_again() {
        // Pass 2 of the fake moves 1 and 2, but only 1 must move.
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[1, 100]],
            uv_moves: &[1, 2],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1, 2, 3]);
        assert_eq!(
            moves(&settled).iter().map(|m| m.moved).collect::<Vec<_>>(),
            [1]
        );
        match &settled {
            Settled::Solved { output, .. } => assert_eq!(output, &vec![2, 3, 100]),
            Settled::NoSolution(failure) => panic!("{failure}"),
        }
    }

    #[test]
    fn a_conflict_without_the_moved_package_is_not_its_explanation() {
        // `100` conflicts with the pin of 3, and 3 moves. 1 moves only by the order of the fake.
        // With each pin of pass 1 as a candidate, `{100, 3}` would explain the move of 1.
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[3, 100]],
            uv_moves: &[1, 3],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1, 2, 3]);
        let got = moves(&settled);
        assert_eq!(got.iter().map(|m| m.moved).collect::<Vec<_>>(), [3]);
        assert_eq!(got[0].explanation.set, vec![RootItem::Project(0)]);
    }

    #[test]
    fn a_move_that_a_kept_base_package_forces_names_that_package() {
        // Either 1 or 2 can stay; 1 comes first in `base`, thus 2 moves. `needed_by` holds one
        // project requirement and a kept pin, thus the requirement forces the move.
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[1, 2, 100]],
            uv_moves: &[1, 2],
            relaxed: &[(0, &[7])],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1, 2, 3]);
        let got = moves(&settled);
        assert_eq!(got.iter().map(|m| m.moved).collect::<Vec<_>>(), [2]);
        assert_eq!(
            got[0].explanation.set,
            vec![RootItem::Project(0), RootItem::Pinned(1)]
        );
        assert_eq!(got[0].pin, Some((0, "7".to_string())));
        assert_eq!(fake.relaxed_calls.get(), 2);
    }

    #[test]
    fn two_project_requirements_give_no_pin() {
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100, 101]],
            uv_moves: &[1],
            relaxed: &[(0, &[9])],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 2, &[1, 2]);
        let got = moves(&settled);
        assert_eq!(
            got[0].explanation.set,
            vec![RootItem::Project(0), RootItem::Project(1)]
        );
        assert_eq!(got[0].pin, None);
        assert_eq!(fake.relaxed_calls.get(), 0);
    }

    #[test]
    fn two_independent_pins_each_keep_their_own_moves() {
        // Each move has its own forcing requirement. With the pins of all moves in it, the
        // relaxed solve of one requirement fails on the pin that the other requirement moves.
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100], &[2, 101]],
            uv_moves: &[1, 2],
            relaxed: &[(0, &[1]), (1, &[2])],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 2, &[1, 2]);
        let pins: Vec<_> = moves(&settled).iter().map(|m| m.pin.clone()).collect();
        assert_eq!(
            pins,
            [Some((0, "1".to_string())), Some((1, "2".to_string()))]
        );
    }

    #[test]
    fn a_requirement_that_cannot_relax_gets_no_relaxed_solve() {
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100]],
            uv_moves: &[1],
            relaxed: &[(0, &[9])],
            not_relaxable: &[0],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1, 2]);
        assert_eq!(moves(&settled)[0].pin, None);
        assert_eq!(fake.relaxed_calls.get(), 0);
    }

    #[test]
    fn one_pin_search_for_each_project_requirement() {
        let fake = Fake {
            base: &[1, 2, 3, 4],
            conflicts: &[&[1, 100], &[2, 100], &[4, 100]],
            uv_moves: &[1, 2, 4],
            relaxed: &[(0, &[9])],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[1, 2, 3, 4]);
        let got = moves(&settled);
        assert_eq!(got.len(), 3);
        assert!(
            got.iter().all(|m| m.pin == Some((0, "9".to_string()))),
            "{got:?}"
        );
        // The solve that finds `9`, and the solve that finds no newer version.
        assert_eq!(fake.relaxed_calls.get(), 2);
        // Pass 1, pass 2, three trials to pin again, the three searches, and the pin search.
        let searches: usize = got.iter().map(|m| m.explanation.solves).sum();
        assert_eq!(solves, 2 + 3 + searches + 2);
    }

    #[test]
    fn the_pin_is_the_newest_version_that_the_plan_accepts() {
        // The fake selects the oldest version first, as a solver can.
        let fake = Fake {
            base: &[1],
            conflicts: &[&[1, 100]],
            uv_moves: &[1],
            relaxed: &[(0, &[3, 5, 9])],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1]);
        assert_eq!(moves(&settled)[0].pin, Some((0, "9".to_string())));
        // `3`, then newer than `3`, then newer than `5`, then newer than `9`, which fails.
        assert_eq!(fake.relaxed_calls.get(), 4);
    }

    #[test]
    fn a_request_that_excludes_the_base_version_is_the_move() {
        // Requirement 0 names base package 1 and excludes its base version. Pass 1 pins only 2.
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100]],
            excluding: &[(1, 0)],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[2]);
        let got = moves(&settled);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].moved, &got[0].explanation.set, &got[0].pin),
            (1, &vec![RootItem::Project(0)], &None)
        );
        assert_eq!(got[0].explanation.derivation, "conflict [1, 100]");
        // The derivation of the request, and pass 1.
        assert_eq!(solves, 2);
    }

    #[test]
    fn a_request_that_solves_with_the_base_version_is_an_error() {
        let fake = Fake {
            base: &[1],
            excluding: &[(1, 0)],
            ..Fake::default()
        };
        let result = futures_util::FutureExt::now_or_never(settle(&fake, 1, fake.base, &[]))
            .expect("the fake solve never waits");
        assert!(
            matches!(&result, Err(PkgError::Solve(message))
                if message == "a request that excludes a base version solved with that version"),
            "{:?}",
            result.err()
        );
    }

    fn settle_error(fake: &Fake<'_>, unused: &[u32]) -> PkgError {
        futures_util::FutureExt::now_or_never(settle(fake, 1, fake.base, unused))
            .expect("the fake solve never waits")
            .err()
            .expect("settle gives an error")
    }

    #[test]
    fn a_pin_that_admits_another_version_in_pass_one_is_an_error() {
        let fake = Fake {
            base: &[1, 2, 3],
            inexact: &[3],
            ..Fake::default()
        };
        assert!(
            matches!(&settle_error(&fake, &[1, 2, 3]), PkgError::Solve(message)
                if message == "the solution moves base packages that it does not report: 3"),
        );
    }

    #[test]
    fn a_pin_that_admits_another_version_after_pass_two_is_an_error() {
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[1, 100]],
            uv_moves: &[1],
            inexact: &[3],
            ..Fake::default()
        };
        assert!(
            matches!(&settle_error(&fake, &[1, 2, 3]), PkgError::Solve(message)
                if message == "the solution moves base packages that it does not report: 3"),
        );
    }

    #[test]
    fn a_request_move_and_a_solver_move_keep_the_order_of_the_base() {
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100], &[2, 100]],
            uv_moves: &[1, 2],
            excluding: &[(2, 0)],
            ..Fake::default()
        };
        let (settled, _) = run_settle(&fake, 1, &[1]);
        let got = moves(&settled);
        assert_eq!(got.iter().map(|m| m.moved).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(got[1].explanation.set, vec![RootItem::Project(0)]);
        assert_eq!(got[1].pin, None);
    }

    #[test]
    fn a_single_move_is_not_tried_again() {
        // The trial of the only move has the items of pass 1, which failed.
        let fake = Fake {
            base: &[1, 2],
            conflicts: &[&[1, 100]],
            uv_moves: &[1],
            relaxed: &[(0, &[9])],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[1, 2]);
        let got = moves(&settled);
        assert_eq!(got.iter().map(|m| m.moved).collect::<Vec<_>>(), [1]);
        // Pass 1, pass 2, the search, and the 2 solves of the pin search.
        assert_eq!(solves, 2 + got[0].explanation.solves + 2);
    }

    #[test]
    fn pass_two_without_a_solution_gives_its_failure() {
        let fake = Fake {
            base: &[1],
            conflicts: &[&[100]],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[1]);
        match settled {
            Settled::NoSolution(failure) => assert_eq!(failure, "conflict [100]"),
            Settled::Solved { .. } => panic!("pass 2 has no solution"),
        }
        assert_eq!(solves, 2);
    }

    #[test]
    fn an_empty_base_does_not_solve_pass_one_again() {
        let fake = Fake {
            conflicts: &[&[100]],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 1, &[]);
        assert!(matches!(settled, Settled::NoSolution(_)));
        assert_eq!(solves, 1);
    }

    #[test]
    fn an_operational_error_of_pass_one_stops_before_pass_two() {
        let fake = Fake {
            base: &[1],
            network_error: true,
            ..Fake::default()
        };
        let result = futures_util::FutureExt::now_or_never(settle(&fake, 1, fake.base, &[1]))
            .expect("the fake solve never waits");
        assert!(matches!(result, Err(PkgError::Network { .. })));
        assert_eq!(fake.calls.get(), 1);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "each unused package is a base package")]
    fn an_unused_package_outside_the_base_is_a_bug() {
        let fake = Fake {
            base: &[1],
            ..Fake::default()
        };
        let _ = futures_util::FutureExt::now_or_never(settle(&fake, 1, fake.base, &[2]));
    }

    #[test]
    fn moves_cost_grows_with_log_of_the_base() {
        let base: Vec<u32> = (0..90).collect();
        let fake = Fake {
            base: &base,
            conflicts: &[&[37, 102], &[60, 102]],
            uv_moves: &[37, 60],
            relaxed: &[(2, &[10])],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 4, &base);
        assert_eq!(moves(&settled).len(), 2);
        // Pass 1, pass 2, 2 trials, 2 searches over 92 candidates (4 project requirements and 88
        // kept pins) of at most 2 log2(92) + 2 solves each, and the 2 solves of the pin search.
        assert!(solves <= 2 + 2 + 2 * 16 + 2, "{solves} solves");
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
