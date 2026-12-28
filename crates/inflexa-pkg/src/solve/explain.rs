use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::error::{PkgError, Result};
use crate::solve::result::{ConflictRoot, Requirement, SolveConflict};

/// A direct requirement of the root of a solve: a project requirement by its index, a base
/// package by its name, or a base package pinned to its base version.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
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

/// The solve of one ecosystem over root items. Each solve that is not relaxed has the same
/// candidates.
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

    fn derivation(failure: &Self::Failure) -> String;

    /// The packages that `failure` names. For the solver they only select the next solve, thus a
    /// wrong or absent name costs solves and changes no result. The names of an `Explanation` are of
    /// the failure of its set.
    fn named_in(failure: &Self::Failure) -> BTreeSet<N>;

    /// The text of the package name `name`.
    fn name(name: &N) -> String;

    /// The package of project requirement `index`.
    fn requested(&self, index: usize) -> Option<&N>;

    /// Each base package that `output` holds: pinned when it has its base version, else by name.
    fn base_in(&self, output: &Self::Output) -> Vec<RootItem<N>>;

    /// A pin of project requirement `index` can keep the base: the requirement has a version
    /// constraint, and it does not name a base package, whose pin would undo the request.
    fn relaxable(&self, index: usize) -> bool;

    /// The version of the package of project requirement `index` in `output`.
    fn version_in(&self, output: &Self::Output, index: usize) -> Option<String>;

    /// The project requirement on the base package `name` whose version constraint excludes
    /// the base version of `name`.
    fn excluding_request(&self, name: &N) -> Option<usize>;
}

struct FailedSet<N> {
    items: Vec<RootItem<N>>,
    failure: Derivation<N>,
}

/// The most names of `counted` that `keep_maximal` can remove.
pub(crate) struct DropLimit<N> {
    pub counted: BTreeSet<N>,
    pub most: usize,
    /// The counted names of the first group. Each next group ends after two times as many.
    pub first: usize,
    /// The counted names that need the key. When the key must leave, each of them gets a solve, because
    /// most of them must leave too. Each one is a name of the search.
    pub needed_by: BTreeMap<N, Vec<N>>,
}

impl<N: Ord> DropLimit<N> {
    /// The ends of the groups of `names`, without the last one. The names before the first counted one
    /// are a group, thus a conflict with them decides at once that a counted name must leave.
    fn ends(&self, names: &[N]) -> Vec<usize> {
        debug_assert!(self.first > 0, "a first group with no name never ends");
        let counted: Vec<usize> = (0..names.len())
            .filter(|&index| self.counted.contains(&names[index]))
            .collect();
        let next = std::iter::successors(Some(self.first), |count| Some(count * 2));
        std::iter::once(0)
            .chain(next)
            .map_while(|count| counted.get(count).copied())
            .collect()
    }
}

/// The result of `keep_maximal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept<N> {
    /// The names that stay. When `must_leave` is over the limit, only the first of them.
    pub names: Vec<N>,
    /// The counted names that cannot stay beside `names`.
    pub must_leave: BTreeSet<N>,
}

/// The text of a failure, and the packages that it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Derivation<N> {
    pub text: String,
    pub named: BTreeSet<N>,
}

/// The answers of `solver` to "do these items solve?". Only a solve gives an answer. It also answers
/// for other sets, because one more requirement never makes a failed solve succeed: a solution
/// answers for each set that it satisfies, and a failed set for each set that implies it.
///
/// `causes` holds the last different sets that `explain` found, the newest one first. They are only
/// guesses.
pub(crate) struct Facts<'a, N, S> {
    solver: &'a S,
    project: usize,
    solves: Cell<usize>,
    limit: usize,
    satisfied: RefCell<Vec<BTreeSet<RootItem<N>>>>,
    failed: RefCell<Vec<FailedSet<N>>>,
    causes: RefCell<VecDeque<Vec<RootItem<N>>>>,
}

/// Each guess of a wrong cause costs a solve, thus this count bounds the waste of one explanation.
const MAX_CAUSES: usize = 4;

/// The most guesses of one search that a name must leave, but that a solve refutes. A conflict can name
/// many packages, and many can need one name, thus this count bounds the waste.
const MAX_WRONG_GUESSES: usize = 4;

/// The guesses of one search that a name must leave, and the count of the ones that a solve refuted. A
/// known answer costs no solve, thus it does not count.
struct Guesses<'f, 'a, N, S> {
    facts: &'f Facts<'a, N, S>,
    wrong: usize,
}

impl<N: Clone + Ord, S: RootSolver<N>> Guesses<'_, '_, N, S> {
    /// Whether `items` cannot solve, or `false` when the answer needs a solve and no guess is left.
    async fn fails(&mut self, items: &[RootItem<N>]) -> Result<bool> {
        if let Some(fails) = self.facts.known_to_fail(items) {
            return Ok(fails);
        }
        if self.wrong == MAX_WRONG_GUESSES {
            return Ok(false);
        }
        let fails = self.facts.record(items).await?.is_err();
        self.wrong += usize::from(!fails);
        Ok(fails)
    }
}

/// A minimal subset of the candidates that cannot solve with `fixed`, and the derivation that the
/// solver gives for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Explanation<N> {
    pub set: Vec<RootItem<N>>,
    pub derivation: Derivation<N>,
}

impl<'a, N: Clone + Ord, S: RootSolver<N>> Facts<'a, N, S> {
    /// `project` is the count of the project requirements of `solver`.
    pub(crate) fn new(solver: &'a S, project: usize) -> Self {
        Self {
            solver,
            project,
            solves: Cell::new(0),
            limit: usize::MAX,
            satisfied: RefCell::default(),
            failed: RefCell::default(),
            causes: RefCell::default(),
        }
    }

    /// After `limit` solves, each other solve is an error.
    pub(crate) fn with_limit(self, limit: usize) -> Self {
        Self { limit, ..self }
    }

    pub(crate) fn solves(&self) -> usize {
        self.solves.get()
    }

    /// The project requirements, then the packages of `names` by name.
    pub(crate) fn with_project(&self, names: &[N]) -> Vec<RootItem<N>> {
        (0..self.project)
            .map(RootItem::Project)
            .chain(names.iter().cloned().map(RootItem::Base))
            .collect()
    }

    /// Whether `items` cannot solve.
    pub(crate) async fn fails(&self, items: &[RootItem<N>]) -> Result<bool> {
        match self.known_to_fail(items) {
            Some(fails) => Ok(fails),
            None => Ok(self.run(items).await?.is_err()),
        }
    }

    /// Whether a kept answer decides that `items` fail, or `None` when no answer does.
    fn known_to_fail(&self, items: &[RootItem<N>]) -> Option<bool> {
        if self.is_satisfied(items) {
            return Some(false);
        }
        self.smallest_failed(items).map(|_| true)
    }

    /// The solution of `items`, or `None` when they cannot solve.
    pub(crate) async fn attempt(&self, items: &[RootItem<N>]) -> Result<Option<S::Output>> {
        if self.smallest_failed(items).is_some() {
            return Ok(None);
        }
        Ok(self.run(items).await?.ok())
    }

    /// Solves `items`. When they fail, also solves the ones whose packages the failure names: a
    /// small failed set answers for many others.
    async fn run(
        &self,
        items: &[RootItem<N>],
    ) -> Result<std::result::Result<S::Output, S::Failure>> {
        let solved = self.record(items).await?;
        if let Err(failure) = &solved {
            let names = S::named_in(failure);
            let named: Vec<RootItem<N>> = items
                .iter()
                .filter(|item| match item {
                    RootItem::Project(index) => self
                        .solver
                        .requested(*index)
                        .is_some_and(|name| names.contains(name)),
                    RootItem::Base(name) | RootItem::Pinned(name) => names.contains(name),
                })
                .cloned()
                .collect();
            if !named.is_empty() && named.len() < items.len() {
                self.guess_fails(&named).await?;
            }
        }
        Ok(solved)
    }

    /// As `fails`, for a small set: the names in its failure give no smaller one that helps.
    async fn guess_fails(&self, items: &[RootItem<N>]) -> Result<bool> {
        match self.known_to_fail(items) {
            Some(fails) => Ok(fails),
            None => Ok(self.record(items).await?.is_err()),
        }
    }

    /// Solves `items`, and keeps the answer.
    async fn record(
        &self,
        items: &[RootItem<N>],
    ) -> Result<std::result::Result<S::Output, S::Failure>> {
        let solved = self.solve(items, None).await?;
        match &solved {
            Ok(output) => {
                let mut satisfied: BTreeSet<RootItem<N>> = items
                    .iter()
                    .filter(|item| matches!(item, RootItem::Project(_)))
                    .cloned()
                    .collect();
                for item in self.solver.base_in(output) {
                    if let RootItem::Pinned(name) = &item {
                        satisfied.insert(RootItem::Base(name.clone()));
                    }
                    satisfied.insert(item);
                }
                self.satisfied.borrow_mut().push(satisfied);
            }
            Err(failure) => self.failed.borrow_mut().push(FailedSet {
                items: items.to_vec(),
                failure: derivation_of::<N, S>(failure),
            }),
        }
        Ok(solved)
    }

    /// Runs a solve. The answer of a relaxed one is not a fact, because it has other candidates.
    async fn solve(
        &self,
        items: &[RootItem<N>],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<S::Output, S::Failure>> {
        if self.solves.get() >= self.limit {
            return Err(limit_error());
        }
        self.solves.set(self.solves.get() + 1);
        self.solver.solve(items, relaxed).await
    }

    fn is_satisfied(&self, items: &[RootItem<N>]) -> bool {
        self.satisfied
            .borrow()
            .iter()
            .any(|satisfied| items.iter().all(|item| satisfied.contains(item)))
    }

    /// The smallest set that failed and that `items` imply.
    pub(crate) fn smallest_failed(&self, items: &[RootItem<N>]) -> Option<Vec<RootItem<N>>> {
        let present: BTreeSet<&RootItem<N>> = items.iter().collect();
        let pinned: BTreeSet<&N> = items
            .iter()
            .filter_map(|item| match item {
                RootItem::Pinned(name) => Some(name),
                RootItem::Project(_) | RootItem::Base(_) => None,
            })
            .collect();
        let is_implied = |item: &RootItem<N>| {
            present.contains(item) || matches!(item, RootItem::Base(name) if pinned.contains(name))
        };
        self.failed
            .borrow()
            .iter()
            .filter(|set| set.items.iter().all(is_implied))
            .min_by_key(|set| set.items.len())
            .map(|set| set.items.clone())
    }

    /// The derivation of the failure of exactly `items`, in their order, or `None` when they solve.
    pub(crate) async fn derivation(&self, items: &[RootItem<N>]) -> Result<Option<Derivation<N>>> {
        let known = self
            .failed
            .borrow()
            .iter()
            .find(|set| set.items == items)
            .map(|set| set.failure.clone());
        if known.is_some() {
            return Ok(known);
        }
        Ok(self
            .record(items)
            .await?
            .err()
            .map(|failure| derivation_of::<N, S>(&failure)))
    }

    /// Finds a minimal subset `C` of `candidates` such that `fixed + C` cannot solve (QuickXplain,
    /// Junker 2004).
    ///
    /// `forcing` is a guess of `C`: project requirements of `candidates` in their order. It, then the
    /// last causes, get a solve until one of them fails. When that one is `C`, no other solve can be
    /// necessary, and when it is not, `C` is the same.
    ///
    /// The caller knows that `fixed + candidates` cannot solve. Minimality holds because one more
    /// requirement never makes a failed solve succeed. `C` keeps the order of `candidates`.
    pub(crate) async fn explain(
        &self,
        fixed: &[RootItem<N>],
        candidates: &[RootItem<N>],
        forcing: &[RootItem<N>],
    ) -> Result<Explanation<N>> {
        for guess in self.guesses(candidates, forcing) {
            if self.guess_fails(&[fixed, &guess].concat()).await? {
                break;
            }
        }
        let mut chosen = if self.fails(fixed).await? {
            Vec::new()
        } else {
            let all: Vec<usize> = (0..candidates.len()).collect();
            self.quick_xplain(fixed, candidates, &[], false, &all)
                .await?
        };
        chosen.sort_unstable();
        let trial = with(fixed, candidates, &chosen);
        let Some(derivation) = self.derivation(&trial).await? else {
            return Err(PkgError::Solve(
                "a failed solve succeeded when it ran again; the solver is not deterministic"
                    .to_string(),
            ));
        };
        let set: Vec<RootItem<N>> = chosen.iter().map(|&i| candidates[i].clone()).collect();
        let mut causes = self.causes.borrow_mut();
        causes.retain(|cause| *cause != set);
        causes.push_front(set.clone());
        causes.truncate(MAX_CAUSES);
        Ok(Explanation { set, derivation })
    }

    fn guesses(
        &self,
        candidates: &[RootItem<N>],
        forcing: &[RootItem<N>],
    ) -> Vec<Vec<RootItem<N>>> {
        let candidates: BTreeSet<&RootItem<N>> = candidates.iter().collect();
        let causes = self.causes.borrow();
        let known = causes
            .iter()
            .filter(|cause| cause.iter().all(|item| candidates.contains(item)))
            .cloned();
        std::iter::once(forcing.to_vec()).chain(known).collect()
    }

    async fn quick_xplain(
        &self,
        fixed: &[RootItem<N>],
        candidates: &[RootItem<N>],
        base: &[usize],
        added: bool,
        remaining: &[usize],
    ) -> Result<Vec<usize>> {
        if added && self.fails(&with(fixed, candidates, base)).await? {
            return Ok(Vec::new());
        }
        if remaining.len() <= 1 {
            return Ok(remaining.to_vec());
        }
        let (first, second) = remaining.split_at(remaining.len() / 2);
        let base_first: Vec<usize> = base.iter().chain(first).copied().collect();
        let from_second =
            Box::pin(self.quick_xplain(fixed, candidates, &base_first, true, second)).await?;
        let base_second: Vec<usize> = base.iter().chain(&from_second).copied().collect();
        let is_added = !from_second.is_empty();
        let from_first =
            Box::pin(self.quick_xplain(fixed, candidates, &base_second, is_added, first)).await?;
        Ok(from_first.into_iter().chain(from_second).collect())
    }

    /// The project requirements, `held`, and the packages of `names` by name.
    fn with_held(&self, held: &[RootItem<N>], names: &[N]) -> Vec<RootItem<N>> {
        let mut items = self.with_project(names);
        items.splice(self.project..self.project, held.iter().cloned());
        items
    }

    /// The packages of `names` that stay beside the project requirements and `held`: each one that
    /// solves with the ones before it that stay. Thus the answer for the first names is final.
    ///
    /// With `limit`, the search reads the names in groups, and it stops when more names of
    /// `limit.counted` than `limit.most` must leave.
    pub(crate) async fn keep_maximal(
        &self,
        held: &[RootItem<N>],
        names: &[N],
        limit: Option<&DropLimit<N>>,
    ) -> Result<Kept<N>> {
        let is_counted = |name: &N| limit.is_some_and(|limit| limit.counted.contains(name));
        let is_over =
            |must_leave: &BTreeSet<N>| limit.is_some_and(|limit| must_leave.len() > limit.most);
        let mut kept: Vec<N> = Vec::new();
        // The counted names that cannot stay beside `kept`, also the ones of a later group.
        let mut must_leave: BTreeSet<N> = BTreeSet::new();
        let mut guesses = Guesses {
            facts: self,
            wrong: 0,
        };
        let mut start = 0;
        for end in limit
            .map_or_else(Vec::new, |limit| limit.ends(names))
            .into_iter()
            .chain([names.len()])
        {
            // This loop only finds answers. The split decides, because a removed name can still stay.
            // `seen` has the names of the conflicts. A solve of them is much faster than one of `rest`,
            // thus `rest` gets a solve only when they have no conflict.
            let mut rest = [&kept, &names[start..end]].concat();
            let mut seen: BTreeSet<N> = BTreeSet::new();
            let is_final: BTreeSet<N> = kept.iter().cloned().collect();
            loop {
                if is_over(&must_leave) {
                    return Ok(Kept {
                        names: kept,
                        must_leave,
                    });
                }
                rest.retain(|name| !must_leave.contains(name));
                let of_seen: Vec<N> = rest.iter().filter(|n| seen.contains(n)).cloned().collect();
                let mut items = self.with_held(held, &of_seen);
                if of_seen.is_empty() || !self.fails(&items).await? {
                    items = self.with_held(held, &rest);
                    if !self.fails(&items).await? {
                        break;
                    }
                }
                let Some(conflict) = self
                    .smallest_failed(&items)
                    .filter(|conflict| conflict.len() < self.project + held.len() + rest.len())
                else {
                    break;
                };
                let name_of = |item: &RootItem<N>| match item {
                    RootItem::Base(name) | RootItem::Pinned(name) if !held.contains(item) => {
                        Some(name.clone())
                    }
                    RootItem::Base(_) | RootItem::Pinned(_) | RootItem::Project(_) => None,
                };
                let (open, fixed): (Vec<_>, Vec<_>) = conflict
                    .into_iter()
                    .partition(|item| name_of(item).is_some_and(|name| !is_final.contains(&name)));
                seen.extend(open.iter().chain(&fixed).filter_map(name_of));
                let open: BTreeSet<N> = open.iter().filter_map(name_of).collect();
                let Some(last) = rest.iter().rposition(|name| open.contains(name)) else {
                    break;
                };
                // The names of `fixed` stay, thus a name that fails beside them must leave.
                let with_fixed = |name: &N| [&fixed[..], &[RootItem::Base(name.clone())]].concat();
                let mut found = None;
                for name in open.iter().rev().filter(|name| is_counted(name)) {
                    if guesses.fails(&with_fixed(name)).await? {
                        found = Some(name.clone());
                        break;
                    }
                }
                let (Some(limit), Some(found)) = (limit, found) else {
                    rest.remove(last);
                    continue;
                };
                must_leave.insert(found.clone());
                let mut open = VecDeque::from([found]);
                while let Some(name) = open.pop_front() {
                    for other in limit.needed_by.get(&name).into_iter().flatten() {
                        if is_over(&must_leave) {
                            break;
                        }
                        if must_leave.contains(other) || is_final.contains(other) {
                            continue;
                        }
                        if guesses.fails(&with_fixed(other)).await? {
                            must_leave.insert(other.clone());
                            open.push_back(other.clone());
                        }
                    }
                }
            }
            self.keep_split(held, &mut kept, &names[start..end]).await?;
            let stays: BTreeSet<&N> = kept.iter().collect();
            let leave = names[start..end]
                .iter()
                .filter(|name| is_counted(name) && !stays.contains(name));
            must_leave.extend(leave.cloned());
            if is_over(&must_leave) {
                break;
            }
            start = end;
        }
        Ok(Kept {
            names: kept,
            must_leave,
        })
    }

    async fn keep_split(
        &self,
        held: &[RootItem<N>],
        kept: &mut Vec<N>,
        candidates: &[N],
    ) -> Result<()> {
        if candidates.is_empty() {
            return Ok(());
        }
        let trial: Vec<N> = kept.iter().chain(candidates).cloned().collect();
        if !self.fails(&self.with_held(held, &trial)).await? {
            kept.extend_from_slice(candidates);
            return Ok(());
        }
        if candidates.len() > 1 {
            let (first, second) = candidates.split_at(candidates.len() / 2);
            Box::pin(self.keep_split(held, kept, first)).await?;
            Box::pin(self.keep_split(held, kept, second)).await?;
        }
        Ok(())
    }

    /// The project requirements in the smallest known conflict of `items`.
    pub(crate) fn forcing(&self, items: &[RootItem<N>]) -> Vec<RootItem<N>> {
        self.smallest_failed(items)
            .into_iter()
            .flatten()
            .filter(|item| matches!(item, RootItem::Project(_)))
            .collect()
    }

    /// Solves `pinned` at the base versions beside the project requirements that do not force
    /// `failed` to fail, or alone when they cannot. An explanation asks for many subsets of these
    /// items, and one solution answers for each of them.
    pub(crate) async fn solve_unforced(
        &self,
        pinned: impl Iterator<Item = N>,
        failed: &[RootItem<N>],
    ) -> Result<()> {
        let forcing = self.forcing(failed);
        let pins: Vec<RootItem<N>> = pinned.map(RootItem::Pinned).collect();
        let unforced = self
            .with_project(&[])
            .into_iter()
            .filter(|item| !forcing.contains(item))
            .chain(pins.iter().cloned())
            .collect::<Vec<_>>();
        if self.fails(&unforced).await? {
            self.fails(&pins).await?;
        }
        Ok(())
    }
}

fn derivation_of<N, S: RootSolver<N>>(failure: &S::Failure) -> Derivation<N> {
    Derivation {
        text: S::derivation(failure),
        named: S::named_in(failure),
    }
}

pub(crate) fn limit_error() -> PkgError {
    PkgError::Solve("the limit of solves of this explanation is reached".to_string())
}

/// The conflict of a solve that explains nothing.
pub(crate) fn unexplained_conflict(root: ConflictRoot) -> PkgError {
    PkgError::Conflict(Box::new(SolveConflict::new(
        root,
        Vec::new(),
        String::new(),
    )))
}

/// The conflict of `fixed` and `candidates`, which cannot solve, or the operational error that stopped
/// its explanation. The chain has a minimal set of `candidates`, then `fixed`. `forcing` is the one of
/// `Facts::explain`.
pub(crate) async fn explain_conflict<N: Clone + Ord, S: RootSolver<N>>(
    root: ConflictRoot,
    facts: &Facts<'_, N, S>,
    fixed: &[RootItem<N>],
    candidates: &[RootItem<N>],
    forcing: &[RootItem<N>],
    requirement: impl Fn(&RootItem<N>) -> Requirement,
) -> PkgError {
    match facts.explain(fixed, candidates, forcing).await {
        Ok(explanation) => PkgError::Conflict(Box::new(SolveConflict::new(
            root,
            explanation
                .set
                .iter()
                .chain(fixed)
                .map(requirement)
                .collect(),
            explanation.derivation.text,
        ))),
        Err(err) => err,
    }
}

/// The explanation of one move, and the version of the single project requirement of
/// `needed_by` that keeps the base version of each package that it forced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveExplanation<N> {
    pub moved: N,
    pub explanation: Explanation<N>,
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

/// Solves the project requirements with the `base` packages in two passes, and explains each move
/// when `explains` is true. `unused` are the base packages with no project requirement, a subset of
/// `base`.
///
/// - A base package whose project requirement excludes its base version moves by the request.
///   No pass pins it, and its move names that requirement.
/// - Pass 1 pins each other base package. If it solves, only the requests move packages.
/// - Pass 2 requires the unused packages by name. If it has no solution, the result is its
///   failure.
/// - Then each base package that pass 2 moved is pinned again, in the order of `base`, and stays
///   pinned when the solve still succeeds. The packages that stay moved are an inclusion-minimal
///   set of moves, and the last solve that succeeded is the output.
/// - If `held` stays moved, the passes run again with its pin in pass 2, thus `held` never moves. The
///   first run has no pin, because a pin can change the versions that the solver takes.
pub(crate) async fn settle<N: Clone + Ord, S: RootSolver<N>>(
    facts: &Facts<'_, N, S>,
    base: &[N],
    unused: &[N],
    held: Option<&N>,
    explains: bool,
) -> Result<Settled<S::Output, S::Failure, N>> {
    let settled = settle_with(facts, base, unused, &[], explains).await?;
    match (&settled, held) {
        (Settled::Solved { output, .. }, Some(held))
            if moved_in(facts.solver, output).contains(held) =>
        {
            settle_with(facts, base, unused, std::slice::from_ref(held), explains).await
        }
        (Settled::Solved { .. } | Settled::NoSolution(_), _) => Ok(settled),
    }
}

/// As `settle`, but the packages of a group of `first` stay before the ones of the next group and before
/// each other package. In a group, the ones that did not move come first, thus only a package that moved
/// costs a solve.
pub(crate) async fn settle_first<N: Clone + Ord, S: RootSolver<N>>(
    facts: &Facts<'_, N, S>,
    base: &[N],
    unused: &[N],
    held: Option<&N>,
    first: &[Vec<N>],
    explains: bool,
) -> Result<Settled<S::Output, S::Failure, N>> {
    let mut settled = settle(facts, base, unused, held, explains).await?;
    let mut pins: Vec<N> = held.into_iter().cloned().collect();
    let with = |pins: &[N]| {
        let pins = pins.iter().cloned().map(RootItem::Pinned);
        let items = facts.with_project(unused).into_iter().chain(pins);
        items.collect::<Vec<_>>()
    };
    for group in first {
        let Settled::Solved { output, .. } = &settled else {
            break;
        };
        let moved = moved_in(facts.solver, output);
        let (to_try, stay): (Vec<N>, Vec<N>) =
            group.iter().cloned().partition(|name| moved.contains(name));
        // `output` has these pins.
        pins.extend(stay);
        if to_try.is_empty() {
            continue;
        }
        // One solution with all of them answers for each part.
        facts.fails(&with(&[&pins[..], &to_try].concat())).await?;
        for name in to_try {
            pins.push(name);
            if facts.fails(&with(&pins)).await? {
                pins.pop();
            }
        }
        settled = settle_with(facts, base, unused, &pins, explains).await?;
    }
    Ok(settled)
}

async fn settle_with<N: Clone + Ord, S: RootSolver<N>>(
    facts: &Facts<'_, N, S>,
    base: &[N],
    unused: &[N],
    held: &[N],
    explains: bool,
) -> Result<Settled<S::Output, S::Failure, N>> {
    debug_assert!(
        unused.iter().all(|name| base.contains(name)),
        "each unused package is a base package"
    );
    let solver = facts.solver;
    let project_items = || (0..facts.project).map(RootItem::Project);

    let requested: BTreeMap<&N, usize> = base
        .iter()
        .filter_map(|name| Some((name, solver.excluding_request(name)?)))
        .collect();
    let pinnable: Vec<&N> = base
        .iter()
        .filter(|name| !requested.contains_key(name))
        .collect();
    let mut found: BTreeMap<&N, MoveExplanation<N>> = BTreeMap::new();
    for (&name, &index) in requested.iter().filter(|_| explains) {
        let items = [RootItem::Pinned(name.clone()), RootItem::Project(index)];
        let Some(derivation) = facts.derivation(&items).await? else {
            return Err(PkgError::Solve(
                "a request that excludes a base version solved with that version".to_string(),
            ));
        };
        let explanation = Explanation {
            set: vec![RootItem::Project(index)],
            derivation,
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
    // Without a package to pin, pass 2 has the items of pass 1.
    if !pinnable.is_empty()
        && let Some(output) = facts.attempt(&pass1).await?
    {
        reported(solver, base, &output, &requested.into_keys().collect())?;
        let moves = in_base_order(base, found);
        return Ok(Settled::Solved { output, moves });
    }
    let pins = held.iter().cloned().map(RootItem::Pinned);
    let pass2: Vec<RootItem<N>> = facts.with_project(unused).into_iter().chain(pins).collect();
    let mut output = match facts.run(&pass2).await? {
        Ok(output) => output,
        Err(failure) => return Ok(Settled::NoSolution(failure)),
    };

    let unused_set: BTreeSet<&N> = unused.iter().collect();
    let first_moves = moved_in(solver, &output);
    let (candidates, unmoved): (Vec<&N>, Vec<&N>) = pinnable
        .iter()
        .copied()
        .partition(|n| first_moves.contains(n));
    let mut kept: BTreeSet<&N> = unmoved.into_iter().collect();
    let mut moved: Vec<&N> = Vec::new();
    let mut forcing: Vec<Vec<RootItem<N>>> = Vec::new();
    // Most moves have the cause of the move before them. `cause` is only a guess of the next set to
    // solve, and it starts with the project requirements that pass 1 cannot have.
    let mut cause = facts.forcing(&pass1);
    for (index, candidate) in candidates.iter().enumerate() {
        let by_name: Vec<RootItem<N>> = moved
            .iter()
            .chain(&candidates[index + 1..])
            .filter(|n| unused_set.contains(**n))
            .map(|n| RootItem::Base((*n).clone()))
            .collect();
        let pinned = base
            .iter()
            .filter(|n| kept.contains(n) || n == candidate)
            .cloned()
            .map(RootItem::Pinned);
        let items: Vec<RootItem<N>> = project_items()
            .chain(pinned)
            .chain(by_name.iter().cloned())
            .collect();
        let pin = RootItem::Pinned((*candidate).clone());
        if facts.smallest_failed(&items).is_none() {
            let guess: Vec<RootItem<N>> = std::iter::once(pin.clone())
                .chain(by_name)
                .chain(cause.iter().cloned())
                .collect();
            facts.guess_fails(&guess).await?;
        }
        if let Some(trial) = facts.attempt(&items).await? {
            kept.insert(candidate);
            output = trial;
        } else {
            moved.push(candidate);
            cause = facts
                .smallest_failed(&items)
                .into_iter()
                .flatten()
                .filter(|item| *item != pin && !matches!(item, RootItem::Base(_)))
                .collect();
            forcing.push(facts.forcing(&items));
        }
    }
    reported(
        solver,
        base,
        &output,
        &requested.into_keys().chain(moved.iter().copied()).collect(),
    )?;
    if !explains {
        return Ok(Settled::Solved {
            output,
            moves: Vec::new(),
        });
    }
    if !moved.is_empty() {
        facts
            .solve_unforced(pinnable.iter().copied().cloned(), &pass1)
            .await?;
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
    for (package, forcing) in moved.iter().zip(forcing) {
        let mut fixed = vec![RootItem::Pinned((*package).clone())];
        fixed.extend(moved_by_name(&[package]));
        let explanation = facts.explain(&fixed, &kept_items, &forcing).await?;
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
        while let Ok(solved) = facts.solve(&items, Some(&relaxed)).await? {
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
    let moves = in_base_order(base, found);
    Ok(Settled::Solved { output, moves })
}

/// The base packages whose version in `output` differs from their base version.
fn moved_in<N: Ord, S: RootSolver<N>>(solver: &S, output: &S::Output) -> BTreeSet<N> {
    solver
        .base_in(output)
        .into_iter()
        .filter_map(|item| match item {
            RootItem::Base(name) => Some(name),
            RootItem::Project(_) | RootItem::Pinned(_) => None,
        })
        .collect()
}

/// Gives an error when `output` moves a base package that is not in `moved`. Each pin keeps its
/// package at the base version, thus only a pin that admits another version, or a solver that does
/// not obey a pin, gives this error.
fn reported<N: Ord, S: RootSolver<N>>(
    solver: &S,
    base: &[N],
    output: &S::Output,
    moved: &BTreeSet<&N>,
) -> Result<()> {
    let silent: Vec<String> = moved_in(solver, output)
        .iter()
        .filter(|name| base.contains(name) && !moved.contains(name))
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// The derivation of a set of requirements that holds each member of a conflict.
    fn conflict_in<'c>(conflicts: &[&'c [u32]], items: &[u32]) -> Option<&'c [u32]> {
        conflicts
            .iter()
            .copied()
            .find(|conflict| conflict.iter().all(|member| items.contains(member)))
    }

    fn now<T>(future: impl Future<Output = T>) -> T {
        futures_util::FutureExt::now_or_never(future).expect("the fake solve never waits")
    }

    fn pins(names: &[u32]) -> Vec<RootItem<u32>> {
        names.iter().copied().map(RootItem::Pinned).collect()
    }

    struct Explained {
        set: Vec<u32>,
        derivation: String,
        solves: usize,
    }

    fn run(fixed: &[u32], candidates: &[u32], conflicts: &[&[u32]]) -> Explained {
        let base: Vec<u32> = fixed.iter().chain(candidates).copied().collect();
        let fake = Fake {
            base: &base,
            conflicts,
            uv_moves: &base,
            ..Fake::default()
        };
        let facts = Facts::new(&fake, 0);
        let explanation =
            now(facts.explain(&pins(fixed), &pins(candidates), &[])).expect("explain");
        assert_eq!(facts.solves(), fake.calls.get());
        Explained {
            set: explanation
                .set
                .into_iter()
                .map(|item| match item {
                    RootItem::Pinned(name) => name,
                    RootItem::Project(_) | RootItem::Base(_) => panic!("a pin"),
                })
                .collect(),
            derivation: explanation.derivation.text,
            solves: facts.solves(),
        }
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
        assert!(got.set == [2, 5] || got.set == [1, 2, 3], "{:?}", got.set);
        for skip in 0..got.set.len() {
            let mut smaller = got.set.clone();
            smaller.remove(skip);
            assert_eq!(conflict_in(&[&[1, 2, 3], &[2, 5]], &smaller), None);
        }
        assert_eq!(got.derivation, format!("conflict {:?}", got.set));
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
        assert_eq!(got.solves, 1);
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
        /// A failure names no package.
        names_nothing: bool,
        /// Packages that each failure names beside its conflict.
        also_named: &'a [u32],
        /// A solution does not hold these base packages.
        absent: &'a [u32],
        /// A package by name conflicts as its pin, and a solution has only the packages of its items.
        by_name: bool,
        calls: Cell<usize>,
        relaxed_calls: Cell<usize>,
    }

    struct FakeFailure {
        derivation: String,
        named: BTreeSet<u32>,
    }

    /// The package of each project requirement of the fakes.
    const PROJECT: [u32; 4] = [100, 101, 102, 103];

    impl RootSolver<u32> for Fake<'_> {
        type Output = Vec<u32>;
        type Failure = FakeFailure;

        async fn solve(
            &self,
            items: &[RootItem<u32>],
            relaxed: Option<&Relaxed>,
        ) -> Result<std::result::Result<Vec<u32>, FakeFailure>> {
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
                    RootItem::Base(name) => self.by_name.then_some(*name),
                })
                .collect();
            keys.sort_unstable();
            if let Some(conflict) = conflict_in(self.conflicts, &keys) {
                let named = conflict.iter().filter(|_| !self.names_nothing);
                return Ok(Err(FakeFailure {
                    derivation: format!("conflict {conflict:?}"),
                    named: named.chain(self.also_named).copied().collect(),
                }));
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
                    return Ok(Err(FakeFailure {
                        derivation: "no newer version".to_string(),
                        named: BTreeSet::new(),
                    }));
                };
                keys.push(10_000 + version);
            }
            Ok(Ok(keys))
        }

        fn derivation(failure: &FakeFailure) -> String {
            failure.derivation.clone()
        }

        fn named_in(failure: &FakeFailure) -> BTreeSet<u32> {
            failure.named.clone()
        }

        fn requested(&self, index: usize) -> Option<&u32> {
            PROJECT.get(index)
        }

        fn name(name: &u32) -> String {
            name.to_string()
        }

        fn base_in(&self, keys: &Vec<u32>) -> Vec<RootItem<u32>> {
            if self.by_name {
                return keys.iter().copied().map(RootItem::Base).collect();
            }
            let has_pins = keys.iter().any(|key| *key < 100);
            let is_moved = |name: &u32| {
                self.inexact.contains(name)
                    || if has_pins {
                        !keys.contains(name)
                    } else {
                        self.uv_moves.contains(name)
                    }
            };
            self.base
                .iter()
                .filter(|name| !self.absent.contains(name))
                .map(|name| {
                    if is_moved(name) {
                        RootItem::Base(*name)
                    } else {
                        RootItem::Pinned(*name)
                    }
                })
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

    #[test]
    fn a_known_answer_does_not_end_the_limit_of_the_wrong_guesses() {
        let names: Vec<u32> = (0..700).collect();
        let conflicts: Vec<[u32; 2]> = (0..5)
            .map(|pair| [512 + 2 * pair, 513 + 2 * pair])
            .collect();
        let fake = Fake {
            conflicts: &conflicts
                .iter()
                .map(<[u32; 2]>::as_slice)
                .collect::<Vec<_>>(),
            also_named: &names[522..],
            by_name: true,
            ..Fake::default()
        };
        let limit = DropLimit {
            counted: names.iter().copied().collect(),
            most: 20,
            first: 32,
            needed_by: BTreeMap::new(),
        };
        let facts = Facts::new(&fake, 0);
        let kept = now(facts.keep_maximal(&[], &names, Some(&limit))).expect("keep");
        let second: BTreeSet<u32> = conflicts.iter().map(|[_, second]| *second).collect();
        assert_eq!(kept.must_leave, second);
        assert_eq!(facts.solves(), 209);
    }

    fn run_settle(
        fake: &Fake<'_>,
        project: usize,
        unused: &[u32],
    ) -> (Settled<Vec<u32>, FakeFailure, u32>, usize) {
        let facts = Facts::new(fake, project);
        let settled = now(settle(&facts, fake.base, unused, None, true)).expect("settle");
        assert_eq!(facts.solves(), fake.calls.get());
        (settled, facts.solves())
    }

    fn moves(settled: &Settled<Vec<u32>, FakeFailure, u32>) -> &[MoveExplanation<u32>] {
        match settled {
            Settled::Solved { moves, .. } => moves,
            Settled::NoSolution(failure) => panic!("no solution: {}", failure.derivation),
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

    /// 0 excludes 1, the request excludes 40, and the solver moves each package without a pin.
    #[test]
    fn a_package_of_first_that_did_not_move_costs_no_solve() {
        let base: Vec<u32> = (0..=40).collect();
        let fake = Fake {
            base: &base,
            conflicts: &[&[0, 1], &[40, 100]],
            uv_moves: &base,
            ..Fake::default()
        };
        let facts = Facts::new(&fake, 1);
        let settled = now(settle_first(
            &facts,
            &base,
            &base,
            None,
            &[base[1..].to_vec()],
            false,
        ));
        let settled = settled.expect("settle");
        let Settled::Solved { output, .. } = &settled else {
            panic!("no solution");
        };
        assert_eq!(moved_in(&fake, output), BTreeSet::from([0, 40]));
        assert_eq!(facts.solves(), 86);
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
            Settled::NoSolution(failure) => panic!("{}", failure.derivation),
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
    fn a_move_does_not_get_the_cause_of_the_move_before_it() {
        let causes = |conflicts: &[&[u32]], uv_moves: &[u32]| {
            let fake = Fake {
                base: &[1, 2, 3],
                conflicts,
                uv_moves,
                ..Fake::default()
            };
            let (settled, _) = run_settle(&fake, 1, &[1, 2, 3]);
            let causes: Vec<_> = moves(&settled)
                .iter()
                .map(|m| (m.moved, m.explanation.set.clone()))
                .collect();
            causes
        };
        let request = RootItem::Project(0);
        // The cause of the move before is too small, then too large: `[1, 3, 100]` also fails.
        assert_eq!(
            causes(&[&[1, 100], &[2, 3, 100]], &[1, 3]),
            [
                (1, vec![request.clone()]),
                (3, vec![request.clone(), RootItem::Pinned(2)])
            ]
        );
        assert_eq!(
            causes(&[&[1, 2, 100], &[3, 100]], &[2, 3]),
            [
                (2, vec![request.clone(), RootItem::Pinned(1)]),
                (3, vec![request])
            ]
        );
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
        // Pass 1 and the set that its failure names, pass 2, a guess for each move but the first,
        // the base alone, the derivation of the first move, and the pin search.
        assert_eq!(solves, 2 + 1 + 2 + 1 + 1 + 2);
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
        assert_eq!(got[0].explanation.derivation.text, "conflict [1, 100]");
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
        let result = now(settle(&Facts::new(&fake, 1), fake.base, &[], None, true));
        assert!(
            matches!(&result, Err(PkgError::Solve(message))
                if message == "a request that excludes a base version solved with that version"),
            "{:?}",
            result.err()
        );
    }

    fn settle_error(fake: &Fake<'_>, unused: &[u32]) -> PkgError {
        now(settle(&Facts::new(fake, 1), fake.base, unused, None, true))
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
        // Pass 1 and the set that its failure names, pass 2, the base alone, the derivation, and
        // the 2 solves of the pin search.
        assert_eq!(solves, 2 + 1 + 1 + 1 + 2);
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
            Settled::NoSolution(failure) => assert_eq!(failure.derivation, "conflict [100]"),
            Settled::Solved { .. } => panic!("pass 2 has no solution"),
        }
        // Pass 1 and the set that its failure names, and pass 2.
        assert_eq!(solves, 3);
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
        let result = now(settle(&Facts::new(&fake, 1), fake.base, &[1], None, true));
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
        settle_error(&fake, &[2]);
    }

    #[test]
    fn moves_of_one_cause_share_its_search() {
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
        // Pass 1 and the set that its failure names, pass 2, the guess of the second move, the base
        // alone, the derivation of the first move, and the pin search.
        assert_eq!(solves, 2 + 1 + 1 + 1 + 1 + 2);

        // Without a name in a failure: at most 2 log2(92) + 2 solves for each of the 2 searches.
        let fake = Fake {
            names_nothing: true,
            calls: Cell::new(0),
            ..fake
        };
        let (_, solves) = run_settle(&fake, 4, &base);
        assert!(solves <= 2 + 2 + 2 + 1 + 2 * 16 + 2, "{solves} solves");
    }

    /// Each failure names the pins of 90 to 95, thus the cause of a trial is too large, and only the
    /// causes that `explain` found are exact.
    #[test]
    fn the_last_causes_are_the_first_guesses() {
        let base: Vec<u32> = (0..99).collect();
        let solves_of = |kept: &[u32]| {
            let conflicts: Vec<Vec<u32>> = kept
                .iter()
                .zip(1..)
                .map(|(k, m)| vec![m, *k, 100])
                .collect();
            let conflicts: Vec<&[u32]> = conflicts.iter().map(Vec::as_slice).collect();
            let uv_moves: Vec<u32> = (1..).take(kept.len()).collect();
            let fake = Fake {
                base: &base,
                conflicts: &conflicts,
                uv_moves: &uv_moves,
                also_named: &[90, 91, 92, 93, 94, 95],
                ..Fake::default()
            };
            let (settled, solves) = run_settle(&fake, 1, &base);
            for (found, kept) in moves(&settled).iter().zip(kept) {
                assert_eq!(
                    found.explanation.set,
                    vec![RootItem::Project(0), RootItem::Pinned(*kept)]
                );
            }
            assert_eq!(moves(&settled).len(), kept.len());
            solves
        };
        let one_more = |kept: &[u32]| solves_of(kept) - solves_of(&kept[..kept.len() - 1]);
        // The guess of the trial, the derivation, and the guesses of `explain`: 4 causes at most, thus the
        // cause of the first move is found after 3 other ones and not after 4.
        assert_eq!(one_more(&[90, 91, 92, 93, 90]), 10);
        assert_eq!(one_more(&[90, 91, 92, 93, 94, 90]), 15);
        assert_eq!(one_more(&[90, 91, 92, 93, 94]), 18);
    }

    #[test]
    fn two_requests_that_force_each_move_share_the_solve_of_the_pins() {
        // Requirement 1 also excludes the pins of the moves, thus only the pins alone solve.
        let fake = Fake {
            base: &[1, 2, 3, 4, 5],
            conflicts: &[
                &[1, 100],
                &[1, 101],
                &[2, 100],
                &[2, 101],
                &[3, 100],
                &[3, 101],
            ],
            uv_moves: &[1, 2, 3],
            not_relaxable: &[0, 1],
            ..Fake::default()
        };
        let (settled, solves) = run_settle(&fake, 2, &[1, 2, 3, 4, 5]);
        let got = moves(&settled);
        assert_eq!(got.len(), 3);
        assert!(got.iter().all(|found| found.explanation.set.len() == 1));
        assert_eq!(solves, 9);
    }

    #[test]
    fn an_operational_error_stops_the_search() {
        let fake = Fake {
            base: &[1, 2, 3, 4],
            network_error: true,
            ..Fake::default()
        };
        let facts = Facts::new(&fake, 0);
        let result = now(facts.explain(&[], &pins(&[1, 2, 3, 4]), &[]));
        assert!(matches!(result, Err(PkgError::Network { .. })));
        assert_eq!(facts.solves(), 1);
        assert!(facts.satisfied.borrow().is_empty() && facts.failed.borrow().is_empty());
    }

    /// Whether `asked` fails, and the count of solves that the answer cost.
    fn ask(facts: &Facts<'_, u32, Fake<'_>>, asked: &[RootItem<u32>]) -> (bool, usize) {
        let before = facts.solves();
        let fails = now(facts.fails(asked)).expect("an answer");
        (fails, facts.solves() - before)
    }

    #[test]
    fn a_solution_answers_only_for_what_it_holds() {
        use RootItem::{Base, Pinned, Project};
        let fake = Fake {
            base: &[1, 2, 3],
            absent: &[3],
            ..Fake::default()
        };
        let known = [Project(0), Pinned(1)];
        for (asked, solves) in [
            (vec![Project(0), Base(1), Base(2)], 0),
            (vec![Pinned(1), Base(2)], 0),
            // The solution has 2 in another version, no 3, and not the requirement 1.
            (vec![Project(0), Pinned(2)], 1),
            (vec![Project(0), Base(3)], 1),
            (vec![Project(1)], 1),
        ] {
            let facts = Facts::new(&fake, 2);
            assert_eq!(ask(&facts, &known), (false, 1));
            assert_eq!(ask(&facts, &asked), (false, solves), "{asked:?}");
        }
    }

    #[test]
    fn a_failed_set_answers_only_for_a_stronger_set() {
        use RootItem::{Base, Pinned, Project};
        let fake = Fake {
            base: &[1, 2, 3],
            conflicts: &[&[100]],
            names_nothing: true,
            ..Fake::default()
        };
        for (known, asked, solves) in [
            (
                [Project(0), Base(1)],
                vec![Pinned(2), Base(1), Project(0)],
                0,
            ),
            ([Project(0), Base(1)], vec![Project(0), Pinned(1)], 0),
            ([Project(0), Base(1)], vec![Project(0), Pinned(2)], 1),
            ([Project(0), Pinned(1)], vec![Project(0), Base(1)], 1),
            ([Project(0), Pinned(1)], vec![Project(0)], 1),
        ] {
            let facts = Facts::new(&fake, 1);
            assert_eq!(ask(&facts, &known), (true, 1));
            assert_eq!(ask(&facts, &asked), (true, solves), "{known:?} {asked:?}");
        }
    }

    #[test]
    fn a_relaxed_solve_leaves_no_answer() {
        let fake = Fake {
            base: &[1],
            relaxed: &[(0, &[5])],
            ..Fake::default()
        };
        let facts = Facts::new(&fake, 1);
        for (newer_than, solves) in [(None, true), (Some("5".to_string()), false)] {
            let relaxed = Relaxed {
                index: 0,
                newer_than,
            };
            let solved = now(facts.solve(&[RootItem::Project(0)], Some(&relaxed))).expect("solve");
            assert_eq!(solved.is_ok(), solves);
        }
        assert!(facts.satisfied.borrow().is_empty() && facts.failed.borrow().is_empty());
    }

    #[test]
    fn a_set_that_solves_is_an_error() {
        let fake = Fake {
            base: &[1],
            ..Fake::default()
        };
        let result = now(Facts::new(&fake, 0).explain(&[], &pins(&[1]), &[]));
        assert!(
            matches!(&result, Err(PkgError::Solve(message)) if message.contains("not deterministic")),
            "{result:?}"
        );
    }
}
