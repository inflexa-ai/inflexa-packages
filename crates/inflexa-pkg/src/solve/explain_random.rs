//! Random catalogs against a reference that runs each solve and keeps no answer. Each result of
//! `settle`, `keep_maximal`, and `explain` must be equal to the one of the reference.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use crate::error::Result;
use crate::solve::explain::{
    DropLimit, Facts, Kept, Relaxed, RootItem, RootSolver, Settled, settle,
};

const CASES: u64 = 20_000;
const VERSIONS: u8 = 3;
const ANY: u8 = (1 << VERSIONS) - 1;

type Item = RootItem<usize>;

struct Random(u64);

impl Random {
    /// SplitMix64.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit as u64).expect("below a usize")
    }

    fn versions(&mut self) -> u8 {
        u8::try_from(1 + self.below(usize::from(ANY))).expect("a small mask")
    }
}

#[derive(Debug, Clone, Copy)]
enum Naming {
    Conflict,
    Nothing,
    Wrong,
}

/// The packages `0..base` are in the base in version 0. A set of versions is a mask.
#[derive(Debug)]
struct World {
    base: usize,
    packages: usize,
    /// The versions of a package that each version of another one needs.
    needs: BTreeMap<(usize, u8), Vec<(usize, u8)>>,
    project: Vec<(usize, u8)>,
    naming: Naming,
    solves: Cell<usize>,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut random = Random(seed);
        let base = 3 + random.below(6);
        let packages = base + 1 + random.below(3);
        let mut needs: BTreeMap<(usize, u8), Vec<(usize, u8)>> = BTreeMap::new();
        for _ in 0..packages + random.below(3 * packages) {
            let version = random.below(usize::from(VERSIONS));
            let of = (
                random.below(packages),
                u8::try_from(version).expect("small"),
            );
            let versions = random.versions();
            // The base alone solves in most cases, as a real one does.
            let is_of_base = of.0 < base && of.1 == 0 && random.below(20) != 0;
            let on = random.below(if is_of_base { base } else { packages });
            let versions = match (is_of_base, random.below(4)) {
                (true, _) => versions | 1,
                (false, 0) => 0,
                (false, _) => versions,
            };
            needs.entry(of).or_default().push((on, versions));
        }
        let project = (0..1 + random.below(3))
            .map(|_| {
                let package = if random.below(4) == 0 {
                    random.below(packages)
                } else {
                    base + random.below(packages - base)
                };
                (package, random.versions())
            })
            .collect();
        let naming = match seed % 3 {
            0 => Naming::Conflict,
            1 => Naming::Nothing,
            _ => Naming::Wrong,
        };
        Self {
            base,
            packages,
            needs,
            project,
            naming,
            solves: Cell::new(0),
        }
    }

    /// The first solution in a fixed order: the requested packages first and newest, then the
    /// others with the base version first.
    fn solution(&self, items: &[Item], relaxed: Option<&Relaxed>) -> Option<Vec<Option<u8>>> {
        let mut allowed = vec![ANY; self.packages];
        let mut order = Vec::new();
        for item in items {
            let (package, versions) = match item {
                RootItem::Project(index) => {
                    let (package, versions) = self.project[*index];
                    let versions = match relaxed.filter(|r| r.index == *index) {
                        None => versions,
                        Some(relaxed) => relaxed.newer_than.as_ref().map_or(ANY, |newer| {
                            let newer: u8 = newer.parse().expect("a version");
                            ANY & !((2 << newer) - 1)
                        }),
                    };
                    (package, versions)
                }
                RootItem::Base(package) => (*package, ANY),
                RootItem::Pinned(package) => (*package, 1),
            };
            allowed[package] &= versions;
            order.push(package);
        }
        self.assign(vec![None; self.packages], &allowed, &order)
    }

    fn assign(
        &self,
        solved: Vec<Option<u8>>,
        allowed: &[u8],
        order: &[usize],
    ) -> Option<Vec<Option<u8>>> {
        let Some((&package, rest)) = order.split_first() else {
            return Some(solved);
        };
        if solved[package].is_some() {
            return self.assign(solved, allowed, rest);
        }
        let mut versions: Vec<u8> = (0..VERSIONS).collect();
        if package >= self.base {
            versions.reverse();
        }
        versions.into_iter().find_map(|version| {
            if allowed[package] & (1 << version) == 0 {
                return None;
            }
            let mut solved = solved.clone();
            solved[package] = Some(version);
            let mut allowed = allowed.to_vec();
            let mut order = rest.to_vec();
            for &(on, versions) in self.needs.get(&(package, version)).into_iter().flatten() {
                allowed[on] &= versions;
                if solved[on].is_some_and(|version| allowed[on] & (1 << version) == 0) {
                    return None;
                }
                order.push(on);
            }
            self.assign(solved, &allowed, &order)
        })
    }

    fn package(&self, item: &Item) -> usize {
        match item {
            RootItem::Project(index) => self.project[*index].0,
            RootItem::Base(package) | RootItem::Pinned(package) => *package,
        }
    }

    fn named(&self, items: &[Item]) -> BTreeSet<usize> {
        let mut named = items.to_vec();
        match self.naming {
            Naming::Conflict => {
                for index in (0..items.len()).rev() {
                    let item = named.remove(index);
                    if self.solution(&named, None).is_some() {
                        named.insert(index, item);
                    }
                }
            }
            Naming::Nothing => named.clear(),
            Naming::Wrong => named.retain(|item| self.package(item) % 2 == items.len() % 2),
        }
        named.iter().map(|item| self.package(item)).collect()
    }
}

impl RootSolver<usize> for World {
    type Output = Vec<Option<u8>>;
    type Failure = (String, BTreeSet<usize>);

    async fn solve(
        &self,
        items: &[Item],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<Self::Output, Self::Failure>> {
        self.solves.set(self.solves.get() + 1);
        Ok(self
            .solution(items, relaxed)
            .ok_or_else(|| (format!("{items:?}"), self.named(items))))
    }

    /// Each set of items in each order has its own derivation.
    fn derivation(failure: &Self::Failure) -> String {
        failure.0.clone()
    }

    fn named_in(failure: &Self::Failure) -> BTreeSet<usize> {
        failure.1.clone()
    }

    fn name(name: &usize) -> String {
        name.to_string()
    }

    fn requested(&self, index: usize) -> Option<&usize> {
        Some(&self.project[index].0)
    }

    fn base_in(&self, output: &Self::Output) -> Vec<Item> {
        (0..self.base)
            .filter_map(|package| match output[package]? {
                0 => Some(RootItem::Pinned(package)),
                _ => Some(RootItem::Base(package)),
            })
            .collect()
    }

    fn relaxable(&self, index: usize) -> bool {
        let (package, versions) = self.project[index];
        versions != ANY && package >= self.base
    }

    fn version_in(&self, output: &Self::Output, index: usize) -> Option<String> {
        output[self.project[index].0].map(|version| version.to_string())
    }

    fn excluding_request(&self, name: &usize) -> Option<usize> {
        let is_excluding = |(package, versions): &(usize, u8)| package == name && versions & 1 == 0;
        self.project.iter().position(is_excluding)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Move {
    package: usize,
    needed_by: Vec<Item>,
    reason: String,
    pin: Option<(usize, String)>,
}

type Solved = Option<(Vec<Option<u8>>, Vec<Move>)>;

/// The searches without `Facts`: each question is a solve.
struct Reference<'a> {
    world: &'a World,
    solves: Cell<usize>,
    kept_by_a_trial: Cell<usize>,
}

impl Reference<'_> {
    fn solve(&self, items: &[Item], relaxed: Option<&Relaxed>) -> Option<Vec<Option<u8>>> {
        self.solves.set(self.solves.get() + 1);
        self.world.solution(items, relaxed)
    }

    fn fails(&self, items: &[Item]) -> bool {
        self.solve(items, None).is_none()
    }

    fn project(&self) -> Vec<Item> {
        (0..self.world.project.len())
            .map(RootItem::Project)
            .collect()
    }

    fn explain(&self, fixed: &[Item], candidates: &[Item]) -> (Vec<Item>, String) {
        let set = if self.fails(fixed) {
            Vec::new()
        } else {
            self.quick_xplain(fixed, false, candidates)
        };
        let items = [fixed, &set].concat();
        assert!(self.fails(&items), "the set of an explanation fails");
        for skip in 0..set.len() {
            let mut smaller = items.clone();
            smaller.remove(fixed.len() + skip);
            assert!(
                self.world.solution(&smaller, None).is_some(),
                "the set is minimal"
            );
        }
        (set, format!("{items:?}"))
    }

    fn quick_xplain(&self, fixed: &[Item], added: bool, remaining: &[Item]) -> Vec<Item> {
        if added && self.fails(fixed) {
            return Vec::new();
        }
        if remaining.len() <= 1 {
            return remaining.to_vec();
        }
        let (first, second) = remaining.split_at(remaining.len() / 2);
        let from_second = self.quick_xplain(&[fixed, first].concat(), true, second);
        let from_first = self.quick_xplain(
            &[fixed, &from_second].concat(),
            !from_second.is_empty(),
            first,
        );
        [from_first, from_second].concat()
    }

    fn keep_maximal(&self, held: &[Item], names: &[usize]) -> Vec<usize> {
        let mut kept: Vec<Item> = Vec::new();
        for name in names {
            kept.push(RootItem::Base(*name));
            if self.fails(&[&self.project(), held, &kept].concat()) {
                kept.pop();
            }
        }
        kept.iter().map(|item| self.world.package(item)).collect()
    }

    fn settle(&self, base: &[usize], unused: &[usize]) -> Solved {
        let project = self.project();
        let by_name = |names: &[usize]| -> Vec<Item> {
            names
                .iter()
                .filter(|name| unused.contains(name))
                .copied()
                .map(RootItem::Base)
                .collect()
        };
        let pins = |names: &BTreeSet<usize>| -> Vec<Item> {
            names.iter().copied().map(RootItem::Pinned).collect()
        };
        let mut moves: Vec<Move> = Vec::new();
        let mut pinnable = BTreeSet::new();
        for &package in base {
            let Some(index) = self.world.excluding_request(&package) else {
                pinnable.insert(package);
                continue;
            };
            let items = vec![RootItem::Pinned(package), RootItem::Project(index)];
            assert!(self.fails(&items), "the request excludes the base version");
            moves.push(Move {
                package,
                needed_by: vec![RootItem::Project(index)],
                reason: format!("{items:?}"),
                pin: None,
            });
        }
        if let Some(output) = self.solve(&[project.clone(), pins(&pinnable)].concat(), None) {
            return Some((output, moves));
        }
        if pinnable.is_empty() {
            return None;
        }
        let mut output = self.solve(&[project.clone(), by_name(unused)].concat(), None)?;
        let (candidates, kept): (Vec<usize>, Vec<usize>) =
            pinnable.into_iter().partition(|package| {
                self.world
                    .base_in(&output)
                    .contains(&RootItem::Base(*package))
            });
        let mut kept: BTreeSet<usize> = kept.into_iter().collect();
        let mut moved = Vec::new();
        for (index, &candidate) in candidates.iter().enumerate() {
            if moved.is_empty() && index + 1 == candidates.len() {
                moved.push(candidate);
                continue;
            }
            let mut trial = kept.clone();
            trial.insert(candidate);
            let free = [&moved, &candidates[index + 1..]].concat();
            let items = [project.clone(), pins(&trial), by_name(&free)].concat();
            if let Some(solved) = self.solve(&items, None) {
                self.kept_by_a_trial.set(self.kept_by_a_trial.get() + 1);
                kept = trial;
                output = solved;
            } else {
                moved.push(candidate);
            }
        }
        let kept_items = [project, pins(&kept)].concat();
        let mut forced: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let first = moves.len();
        for &package in &moved {
            let mut others = moved.clone();
            others.retain(|other| *other != package);
            let fixed = [vec![RootItem::Pinned(package)], by_name(&others)].concat();
            let (needed_by, reason) = self.explain(&fixed, &kept_items);
            let of_project: Vec<usize> = needed_by
                .iter()
                .filter_map(|item| match item {
                    RootItem::Project(index) => Some(*index),
                    RootItem::Base(_) | RootItem::Pinned(_) => None,
                })
                .collect();
            if let [index] = of_project[..]
                && self.world.relaxable(index)
            {
                forced.entry(index).or_default().insert(package);
            }
            moves.push(Move {
                package,
                needed_by,
                reason,
                pin: None,
            });
        }
        for (index, packages) in forced {
            let mut others = moved.clone();
            others.retain(|other| !packages.contains(other));
            let items = [kept_items.clone(), pins(&packages), by_name(&others)].concat();
            let mut relaxed = Relaxed {
                index,
                newer_than: None,
            };
            while let Some(solved) = self.solve(&items, Some(&relaxed)) {
                relaxed.newer_than = self.world.version_in(&solved, index);
            }
            for found in &mut moves[first..] {
                if packages.contains(&found.package) {
                    found.pin = relaxed.newer_than.clone().map(|version| (index, version));
                }
            }
        }
        moves.sort_by_key(|found| found.package);
        Some((output, moves))
    }
}

fn now<T>(future: impl Future<Output = Result<T>>) -> T {
    futures_util::FutureExt::now_or_never(future)
        .expect("the solve never waits")
        .expect("no operational error")
}

fn settled(
    facts: &Facts<'_, usize, World>,
    base: &[usize],
    unused: &[usize],
    explains: bool,
) -> Solved {
    match now(settle(facts, base, unused, None, explains)) {
        Settled::NoSolution(_) => None,
        Settled::Solved { output, moves } => Some((
            output,
            moves
                .into_iter()
                .map(|found| Move {
                    package: found.moved,
                    needed_by: found.explanation.set,
                    reason: found.explanation.derivation.text,
                    pin: found.pin,
                })
                .collect(),
        )),
    }
}

fn kept_names(facts: &Facts<'_, usize, World>, names: &[usize]) -> Vec<usize> {
    now(facts.keep_maximal(&[], names, None)).names
}

/// The count of cases that reach each path.
#[derive(Default, Debug)]
struct Reached {
    moves: usize,
    causes_of_one_case: usize,
    kept_by_a_trial: usize,
    drops: usize,
    pins: usize,
    empty_causes: usize,
}

/// Tier 1, then Tier 2 when Tier 1 has no solution, as `solve_conda` does. Gives the count of solves
/// of the reference and of `Facts`.
fn check(seed: u64, reached: &mut Reached) -> (usize, usize) {
    let world = World::new(seed);
    let reference = Reference {
        world: &world,
        solves: Cell::new(0),
        kept_by_a_trial: Cell::new(0),
    };
    let base: Vec<usize> = (0..world.base).collect();
    let requested: BTreeSet<usize> = world.project.iter().map(|(package, _)| *package).collect();
    let mut unused = base.clone();
    unused.retain(|package| !requested.contains(package));
    let facts = Facts::new(&world, world.project.len());
    let silent = Facts::new(&world, world.project.len());

    let mut expected = reference.settle(&base, &unused);
    assert_eq!(settled(&facts, &base, &unused, true), expected, "{seed}");
    let outputs = |solved: Solved| solved.map(|(output, _)| output);
    assert_eq!(
        outputs(settled(&silent, &base, &unused, false)),
        expected.as_ref().map(|(output, _)| output.clone()),
        "{seed}"
    );
    let project = reference.project();
    if expected.is_none() {
        let is_impossible = reference.fails(&project);
        assert_eq!(now(facts.fails(&project)), is_impossible, "{seed}");
        assert_eq!(now(silent.fails(&project)), is_impossible, "{seed}");
        if is_impossible {
            let explanation = now(facts.explain(&[], &project, &[]));
            assert_eq!(
                (explanation.set, explanation.derivation.text),
                reference.explain(&[], &project),
                "{seed}"
            );
        } else {
            let kept = reference.keep_maximal(&[], &unused);
            assert_eq!(kept_names(&facts, &unused), kept, "{seed}");
            assert_eq!(kept_names(&silent, &unused), kept, "{seed}");
            // The order of `solve_pypi`: the packages that the conflict does not name come first.
            let (mut order, named): (Vec<usize>, Vec<usize>) =
                unused.iter().partition(|package| *package % 2 == 0);
            order.extend(named);
            let of_order = Facts::new(&world, world.project.len());
            assert_eq!(
                kept_names(&of_order, &order),
                reference.keep_maximal(&[], &order),
                "{seed}"
            );
            now(facts.solve_unforced(unused.iter().copied(), &facts.with_project(&unused)));
            let forcing = facts.forcing(&facts.with_project(&unused));
            for dropped in unused.iter().filter(|package| !kept.contains(package)) {
                reached.drops += 1;
                let fixed = [RootItem::Base(*dropped)];
                let explanation = now(facts.explain(&fixed, &facts.with_project(&kept), &forcing));
                assert_eq!(
                    (explanation.set, explanation.derivation.text),
                    reference.explain(&fixed, &facts.with_project(&kept)),
                    "{seed}"
                );
            }
            let mut last = base.clone();
            last.retain(|package| requested.contains(package) || kept.contains(package));
            expected = reference.settle(&last, &kept);
            assert_eq!(settled(&facts, &last, &kept, true), expected, "{seed}");
            assert_eq!(
                outputs(settled(&silent, &last, &kept, false)),
                expected.as_ref().map(|(output, _)| output.clone()),
                "{seed}"
            );
        }
    }
    let moves = expected.map(|(_, moves)| moves).unwrap_or_default();
    let causes: BTreeSet<&Vec<Item>> = moves.iter().map(|found| &found.needed_by).collect();
    reached.moves += moves.len();
    reached.causes_of_one_case += usize::from(causes.len() > 1);
    reached.kept_by_a_trial += reference.kept_by_a_trial.get();
    reached.pins += moves.iter().filter(|found| found.pin.is_some()).count();
    reached.empty_causes += causes.iter().filter(|cause| cause.is_empty()).count();

    let (before, after) = (reference.solves.get(), facts.solves());
    assert!(after <= 2 * before + 4, "{seed}: {after} for {before}");
    assert!(silent.solves() <= after, "{seed}");
    (before, after)
}

#[test]
fn random_conflicts_give_the_result_of_the_reference() {
    let mut reached = Reached::default();
    let mut solves = (0, 0);
    for seed in 0..CASES {
        let (before, after) = check(seed, &mut reached);
        solves = (solves.0 + before, solves.1 + after);
    }
    eprintln!("{reached:?}, solves {solves:?}");
    let Reached {
        moves,
        causes_of_one_case,
        kept_by_a_trial,
        drops,
        pins,
        empty_causes,
    } = reached;
    for count in [
        moves,
        causes_of_one_case,
        kept_by_a_trial,
        drops,
        pins,
        empty_causes,
    ] {
        assert!(count >= 100, "{count}: a path has too few cases");
    }
}

/// The count of cases of a held package that reach each path.
#[derive(Default, Debug)]
struct ReachedHeld {
    over_the_limit: usize,
    stopped_early: usize,
    below_the_limit: usize,
    cause_with_the_pin: usize,
    moved_without_the_pin: usize,
    moved_back: usize,
}

/// Tier 2 when the unused package `index` of the base keeps its version, with a limit for the drops.
fn check_held(seed: u64, index: usize, reached: &mut ReachedHeld) {
    let world = World::new(seed);
    let reference = Reference {
        world: &world,
        solves: Cell::new(0),
        kept_by_a_trial: Cell::new(0),
    };
    let project = reference.project();
    let base: Vec<usize> = (0..world.base).collect();
    let requested: BTreeSet<usize> = world.project.iter().map(|(package, _)| *package).collect();
    let mut unused = base.clone();
    unused.retain(|package| !requested.contains(package));
    let Some(&held) = unused.get(index) else {
        return;
    };
    let pin = [RootItem::Pinned(held)];
    if world
        .solution(&[&project[..], &pin].concat(), None)
        .is_none()
    {
        return;
    }
    let facts = Facts::new(&world, world.project.len());
    let kept = reference.keep_maximal(&pin, &unused);
    assert_eq!(
        now(facts.keep_maximal(&pin, &unused, None)).names,
        kept,
        "{seed}"
    );
    let by_name: Vec<Item> = kept.iter().copied().map(RootItem::Base).collect();
    let dropped = || unused.iter().filter(|package| !kept.contains(package));

    let is_counted = |package: &usize| !(*package as u64 + seed).is_multiple_of(3);
    let needs = |name: usize| unused.iter().copied().filter(move |of| *of > name);
    let limit = DropLimit {
        counted: base.iter().copied().filter(is_counted).collect(),
        most: usize::from(seed.is_multiple_of(2)),
        first: 1,
        // Some of them are wrong guesses.
        needed_by: unused
            .iter()
            .map(|name| (*name, needs(*name).filter(is_counted).collect()))
            .collect(),
    };
    let counted: BTreeSet<usize> = dropped()
        .copied()
        .filter(|of| limit.counted.contains(of))
        .collect();
    let of_limit = Facts::new(&world, world.project.len());
    let Kept { names, must_leave } = now(of_limit.keep_maximal(&pin, &unused, Some(&limit)));
    if must_leave.len() <= limit.most {
        assert_eq!((&names, &must_leave), (&kept, &counted), "{seed}");
        reached.below_the_limit += usize::from(!counted.is_empty());
    } else {
        assert!(must_leave.is_subset(&counted), "{seed}");
        assert!(kept.starts_with(&names), "{seed}");
        for name in &must_leave {
            let first = names.iter().chain([name]).copied().map(RootItem::Base);
            let items = [&project[..], &pin, &first.collect::<Vec<_>>()].concat();
            assert!(world.solution(&items, None).is_none(), "{seed}");
        }
        reached.over_the_limit += 1;
        reached.stopped_early += usize::from(names.len() < kept.len());
    }

    let without_pin = [&project[..], &by_name].concat();
    let candidates = [&without_pin[..], &pin].concat();
    for &name in dropped() {
        let fixed = [RootItem::Base(name)];
        let found = now(facts.explain(&fixed, &candidates, &[]));
        let found = (found.set, found.derivation.text);
        assert_eq!(found, reference.explain(&fixed, &candidates), "{seed}");
        if reference.fails(&[&fixed[..], &without_pin].concat()) {
            assert_eq!(found, reference.explain(&fixed, &without_pin), "{seed}");
        } else {
            assert!(found.0.contains(&pin[0]), "{seed}");
            reached.cause_with_the_pin += 1;
        }
    }

    let mut last = base;
    last.retain(|package| requested.contains(package) || kept.contains(package));
    let settle_with = |held| {
        let facts = Facts::new(&world, world.project.len());
        match now(settle(&facts, &last, &kept, held, true)) {
            Settled::NoSolution(_) => panic!("{seed}: the pin and the kept packages solve"),
            Settled::Solved { output, moves } => (output, format!("{moves:?}")),
        }
    };
    let (output, moves) = settle_with(Some(&held));
    assert_eq!(output[held], Some(0), "{seed}");
    let (free, free_moves) = settle_with(None);
    let pass_two = world
        .solution(&without_pin, None)
        .expect("the kept packages solve");
    if free[held] != Some(0) {
        reached.moved_without_the_pin += 1;
    } else {
        // Nothing changes for a request that never moved the held package in the end.
        assert_eq!((output, moves), (free, free_moves), "{seed}");
        reached.moved_back += usize::from(pass_two[held] != Some(0));
    }
}

#[test]
fn a_held_package_and_a_limit_give_the_result_of_the_reference() {
    let mut reached = ReachedHeld::default();
    for seed in 0..CASES {
        for index in 0..4 {
            check_held(seed, index, &mut reached);
        }
    }
    eprintln!("{reached:?}");
    let ReachedHeld {
        over_the_limit,
        stopped_early,
        below_the_limit,
        cause_with_the_pin,
        moved_without_the_pin,
        moved_back,
    } = reached;
    for count in [
        over_the_limit,
        stopped_early,
        below_the_limit,
        cause_with_the_pin,
        moved_without_the_pin,
        moved_back,
    ] {
        assert!(count >= 100, "{count}: a path has too few cases");
    }
}
