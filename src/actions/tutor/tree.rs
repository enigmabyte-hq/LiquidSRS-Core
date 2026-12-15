//! The shape of one topic: which subskills are parts of which, and which need others first.

use std::collections::{HashMap, HashSet};

/// How many levels of subskills a topic may have under it.
pub(super) const DEEPEST: usize = 4;

#[derive(Clone, Debug, Default)]
pub(super) struct Shape {
    pub ids: Vec<u64>,
    pub parent: HashMap<u64, u64>,
    pub requires: HashMap<u64, Vec<u64>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    PartOfItself(u64),
    TooDeep(u64),
    NeedsOwnBranch(u64, u64),
    NeedsItself(u64),
}

impl Shape {
    /// A subskill and then each parent above it, or `None` when its parents loop.
    fn line(&self, subskill: u64) -> Option<Vec<u64>> {
        let mut line: Vec<u64> = Vec::new();
        let mut at = Some(subskill);

        while let Some(here) = at {
            if line.contains(&here) {
                return None;
            }
            line.push(here);
            at = self.parent.get(&here).copied();
        }

        Some(line)
    }

    /// How many levels down a subskill sits, 1 for the top.
    pub fn depth(&self, subskill: u64) -> usize {
        self.line(subskill).map_or(usize::MAX, |line| line.len())
    }

    fn is_within(&self, subskill: u64, branch: u64) -> bool {
        self.line(subskill).is_some_and(|line| line.contains(&branch))
    }

    fn required(&self, subskill: u64) -> &[u64] {
        self.requires.get(&subskill).map_or(&[], Vec::as_slice)
    }

    pub fn problem(&self) -> Option<Problem> {
        for &subskill in &self.ids {
            match self.line(subskill) {
                None => return Some(Problem::PartOfItself(subskill)),
                Some(line) if line.len() > DEEPEST => return Some(Problem::TooDeep(subskill)),
                Some(_) => {}
            }
        }

        for &subskill in &self.ids {
            for &other in self.required(subskill) {
                if other != subskill && (self.is_within(subskill, other) || self.is_within(other, subskill)) {
                    return Some(Problem::NeedsOwnBranch(subskill, other));
                }
            }
        }

        self.needing_itself().map(Problem::NeedsItself)
    }

    /// A subskill that needs itself first, counting that a subskill needs what its parents need,
    /// and that a subskill with parts needs every part.
    fn needing_itself(&self) -> Option<u64> {
        let parts = self.parts();
        let mut waiting: HashMap<u64, HashSet<u64>> = self
            .ids
            .iter()
            .map(|&subskill| {
                let own_parts = parts.get(&subskill).into_iter().flatten().copied();
                let required = self
                    .line(subskill)
                    .unwrap_or_default()
                    .into_iter()
                    .flat_map(|above| self.required(above).to_vec());

                (subskill, own_parts.chain(required).collect())
            })
            .collect();

        // Whatever needs nothing that is still waiting can come first. What is left when no
        // subskill can go is waiting on itself.
        loop {
            let free: Vec<u64> = waiting
                .iter()
                .filter(|(_, needs)| needs.iter().all(|needed| !waiting.contains_key(needed)))
                .map(|(&subskill, _)| subskill)
                .collect();

            if free.is_empty() {
                break;
            }
            for subskill in free {
                waiting.remove(&subskill);
            }
        }

        // Following what is still waiting comes back to a subskill already passed.
        let mut passed = HashSet::new();
        let mut at = waiting.keys().copied().min()?;

        while passed.insert(at) {
            at = waiting
                .get(&at)?
                .iter()
                .copied()
                .filter(|needed| waiting.contains_key(needed))
                .min()?;
        }

        Some(at)
    }

    /// Each subskill's direct parts, for the subskills that have any.
    pub fn parts(&self) -> HashMap<u64, Vec<u64>> {
        let mut parts: HashMap<u64, Vec<u64>> = HashMap::new();

        for &subskill in &self.ids {
            if let Some(&parent) = self.parent.get(&subskill) {
                parts.entry(parent).or_default().push(subskill);
            }
        }

        parts
    }

    /// The subskills without parts in a subskill's branch, which hold its levels.
    fn leaves(&self, top: u64, parts: &HashMap<u64, Vec<u64>>) -> Vec<u64> {
        self.branch(top)
            .into_iter()
            .filter(|subskill| !parts.contains_key(subskill))
            .collect()
    }

    /// Each subskill's level, where a subskill with parts has the average level of the parts
    /// under it that have none, rounded down. It is below `mastery` until every one of them is
    /// there, so one strong part doesn't make the whole look learned, and parts not yet started
    /// don't hide the ones that are.
    pub fn rolled_up(&self, levels: &HashMap<u64, i16>, mastery: i16) -> HashMap<u64, i16> {
        let parts = self.parts();
        let mut rolled = levels.clone();

        for &subskill in parts.keys() {
            let held: Vec<i64> = self
                .leaves(subskill, &parts)
                .iter()
                .filter_map(|leaf| levels.get(leaf).copied().map(i64::from))
                .collect();
            let Some(lowest) = held.iter().copied().min() else {
                continue;
            };
            let count = i64::try_from(held.len()).unwrap_or(i64::MAX);
            let average = held.iter().sum::<i64>().checked_div(count).unwrap_or_default();
            let level = if lowest < i64::from(mastery) {
                average.min(i64::from(mastery).saturating_sub(1))
            } else {
                average
            };

            rolled.insert(subskill, i16::try_from(level).unwrap_or_default());
        }

        rolled
    }

    /// The lowest level among the parts under a subskill that have none, or its own.
    pub fn lowest(&self, subskill: u64, levels: &HashMap<u64, i16>) -> i16 {
        self.leaves(subskill, &self.parts())
            .iter()
            .filter_map(|leaf| levels.get(leaf).copied())
            .min()
            .unwrap_or_default()
    }

    /// Whether a subskill is at `target`: itself when it has no parts, else every part under it
    /// that has none.
    pub fn reached(&self, subskill: u64, levels: &HashMap<u64, i16>, target: i16) -> bool {
        self.leaves(subskill, &self.parts())
            .iter()
            .all(|leaf| levels.get(leaf).copied().unwrap_or_default() >= target)
    }

    /// Every subskill, each parent before its parts, siblings in `rank` order.
    pub fn in_order<K: Ord>(&self, rank: impl Fn(u64) -> K) -> Vec<u64> {
        let mut parts = self.parts();
        let mut roots: Vec<u64> = self
            .ids
            .iter()
            .copied()
            .filter(|subskill| !self.parent.contains_key(subskill))
            .collect();

        roots.sort_by_key(|&subskill| rank(subskill));
        for siblings in parts.values_mut() {
            siblings.sort_by_key(|&subskill| rank(subskill));
        }

        let mut order = Vec::with_capacity(self.ids.len());
        let mut stack: Vec<u64> = roots.into_iter().rev().collect();

        while let Some(subskill) = stack.pop() {
            order.push(subskill);
            stack.extend(parts.get(&subskill).into_iter().flatten().rev());
        }

        order
    }

    /// A subskill and everything that is a part of it, at any depth.
    pub fn branch(&self, top: u64) -> Vec<u64> {
        self.ids
            .iter()
            .copied()
            .filter(|&subskill| self.is_within(subskill, top))
            .collect()
    }

    /// The part to work on next: the lowest one below the target whose prerequisites, and its
    /// parents' prerequisites, are at the target. While any part is below the target one of them
    /// is ready, because no subskill needs itself first, unless what is left is `held_back` by a
    /// prerequisite in another topic.
    pub fn next(
        &self,
        levels: &HashMap<u64, i16>,
        target: i16,
        order: &[u64],
        held_back: &HashSet<u64>,
    ) -> Option<u64> {
        let parts = self.parts();
        let level = |subskill: &u64| levels.get(subskill).copied().unwrap_or_default();
        let ready = |subskill: u64| {
            self.line(subskill).unwrap_or_default().into_iter().all(|above| {
                !held_back.contains(&above)
                    && self
                        .required(above)
                        .iter()
                        .all(|&required| self.reached(required, levels, target))
            })
        };

        order
            .iter()
            .copied()
            .filter(|subskill| !parts.contains_key(subskill) && level(subskill) < target && ready(*subskill))
            .min_by_key(level)
    }
}
