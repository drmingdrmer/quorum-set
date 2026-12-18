//! A brute-force model of [`VecProgress`] over joint majorities, the rule of OpenRaft's default
//! membership, and of vote counting over [`ReadOrBoth`].
//!
//! The model keeps each tracked ID's progress and data, and the quorum-accepted value. Its
//! accepted value comes from checking every candidate value against the majority of each config.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use proptest::arbitrary::any;
use proptest::collection::btree_set;
use proptest::collection::vec;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Strategy;
use proptest::test_runner::TestCaseError;
use validit::Validate;

use super::VecProgress;
use super::vec_progress_test::IdValData;
use crate::progress::IdVal;
use crate::progress::VecProgressEntry;
use crate::progress::VecProgressEntryData;
use crate::quorum::BothQuorums;
use crate::quorum::QuorumSet;
use crate::quorum::ReadOrBoth;

type Entry = IdValData<u64, u64, u32>;

/// IDs 1 to 8 appear in rules and learner lists; 9 and 10 are never tracked.
const MAX_ID: u64 = 10;

/// Whether `ids` holds a majority of every config. No config means no quorum.
fn majority_of_each(configs: &[BTreeSet<u64>], ids: &BTreeSet<u64>) -> bool {
    !configs.is_empty()
        && configs.iter().all(|config| 2 * config.intersection(ids).count() > config.len())
}

/// The model of a [`VecProgress`] over `rule`.
#[derive(Debug, Clone)]
struct Model {
    rule: Vec<BTreeSet<u64>>,
    voters: BTreeSet<u64>,
    learners: BTreeSet<u64>,
    /// Progress and data of every tracked ID.
    entries: BTreeMap<u64, (u64, u32)>,
    accepted: u64,
}

impl Model {
    /// Tracks the voters of `rule` and the learners that are not voters, and computes the
    /// accepted value from scratch, as `new()` and `upgrade_quorum_set()` do. `entry` gives an
    /// ID's progress and data.
    fn new(
        rule: Vec<BTreeSet<u64>>,
        learners: &[u64],
        mut entry: impl FnMut(u64) -> (u64, u32),
    ) -> Self {
        let voters: BTreeSet<u64> = rule.iter().flatten().copied().collect();
        let learners: BTreeSet<u64> =
            learners.iter().copied().filter(|id| !voters.contains(id)).collect();
        let entries = voters.iter().chain(&learners).map(|&id| (id, entry(id))).collect();
        let mut model = Self {
            rule,
            voters,
            learners,
            entries,
            accepted: 0,
        };
        model.accepted = model.brute_force_accepted();
        model
    }

    /// The greatest progress value that the voters at or above it hold a quorum at, or 0.
    fn brute_force_accepted(&self) -> u64 {
        let progress = |id: &u64| self.entries[id].0;
        let mut candidates: Vec<u64> = self.voters.iter().map(progress).collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a));
        candidates
            .into_iter()
            .find(|&value| {
                let reached =
                    self.voters.iter().copied().filter(|id| progress(id) >= value).collect();
                majority_of_each(&self.rule, &reached)
            })
            .unwrap_or_default()
    }

    /// Sets the progress of `id`, which must not be lower, and returns the accepted value, or
    /// `None` for an untracked ID.
    fn update(&mut self, id: u64, progress: u64, data: Option<u32>) -> Option<u64> {
        let entry = self.entries.get_mut(&id)?;
        assert!(progress >= entry.0, "the model updates only upward");
        entry.0 = progress;
        if let Some(data) = data {
            entry.1 = data;
        }
        self.accepted = self.accepted.max(self.brute_force_accepted());
        Some(self.accepted)
    }

    /// Lowers the progress of `id` without lowering the accepted value.
    fn reset(&mut self, id: u64, progress: u64) -> Option<(u64, u32)> {
        let entry = self.entries.get_mut(&id)?;
        assert!(progress <= entry.0, "the model resets only downward");
        entry.0 = progress;
        Some(*entry)
    }
}

type Progress = VecProgress<Entry, Vec<BTreeSet<u64>>>;

#[derive(Debug, Clone)]
enum Step {
    /// `increase_to()`, which keeps the progress when the value is not greater.
    IncreaseTo(u64, u64),
    /// `update_progress()` to the current progress plus the given amount.
    UpdateProgress(u64, u64),
    /// `update_entry_with()` that raises the progress by the given amount and sets the data.
    UpdateEntryWith(u64, u64, u32),
    /// `reset_entry_with()` that lowers the progress by up to the given amount.
    ResetEntryWith(u64, u64),
    /// `update_data_with()` that sets the data.
    UpdateDataWith(u64, u32),
    /// `upgrade_quorum_set()` to another rule and learner list.
    Upgrade(Vec<BTreeSet<u64>>, Vec<u64>),
}

/// Applies `step` to `progress` and `model`, and compares what the call returns.
fn apply(
    mut progress: Progress,
    model: &mut Model,
    step: &Step,
    initial: &[u64],
) -> Result<Progress, TestCaseError> {
    let current = |model: &Model, id: u64| model.entries.get(&id).map_or(0, |entry| entry.0);

    match *step {
        Step::IncreaseTo(id, value) => {
            let got = progress.increase_to(&id, value).copied();
            let want = model.update(id, current(model, id).max(value), None);
            prop_assert_eq!(got, want, "increase_to({}, {})", id, value);
        }
        Step::UpdateProgress(id, delta) => {
            let value = current(model, id) + delta;
            let got = progress.update_progress(&id, value).copied();
            prop_assert_eq!(
                got,
                model.update(id, value, None),
                "update_progress({}, {})",
                id,
                value
            );
        }
        Step::UpdateEntryWith(id, delta, data) => {
            let value = current(model, id) + delta;
            let got = progress
                .update_entry_with(&id, |entry| {
                    *entry.progress_mut() = value;
                    *entry.data_mut() = data;
                })
                .copied();
            prop_assert_eq!(
                got,
                model.update(id, value, Some(data)),
                "update_entry_with({}, {})",
                id,
                value
            );
        }
        Step::ResetEntryWith(id, amount) => {
            let value = current(model, id).saturating_sub(amount);
            let got =
                progress.reset_entry_with(&id, |entry| *entry.progress_mut() = value).cloned();
            let want = model.reset(id, value).map(|(value, data)| Entry::new(id, value, data));
            prop_assert_eq!(got, want, "reset_entry_with({}, {})", id, value);
        }
        Step::UpdateDataWith(id, data) => {
            let got = progress.update_data_with(&id, |slot| *slot = data).copied();
            let want = model.entries.get_mut(&id).map(|entry| {
                entry.1 = data;
                data
            });
            prop_assert_eq!(got, want, "update_data_with({})", id);
        }
        Step::Upgrade(ref rule, ref learners) => {
            let entry = |id: u64| Entry::new(id, initial[id as usize], 0);
            progress = progress.upgrade_quorum_set(rule.clone(), learners.clone(), entry);
            let old = std::mem::take(&mut model.entries);
            *model = Model::new(rule.clone(), learners, |id| {
                old.get(&id).copied().unwrap_or((initial[id as usize], 0))
            });
        }
    }
    Ok(progress)
}

/// Compares every observable part of `progress` with `model`.
fn check(progress: &Progress, model: &Model) -> Result<(), TestCaseError> {
    prop_assert_eq!(*progress.quorum_accepted(), model.accepted, "{:?}", model);
    progress.validate().map_err(|e| TestCaseError::fail(format!("validate(): {e}; {model:?}")))?;
    prop_assert_eq!(progress.voter_count(), model.voters.len());

    let ids: Vec<u64> = progress.iter().map(|entry| *entry.id()).collect();
    prop_assert_eq!(ids.len(), model.entries.len(), "each ID once: {:?}", ids);
    let (voters, learners) = ids.split_at(progress.voter_count());
    prop_assert_eq!(
        voters.iter().copied().collect::<BTreeSet<_>>(),
        model.voters.clone(),
        "voters first"
    );
    prop_assert_eq!(
        learners.iter().copied().collect::<BTreeSet<_>>(),
        model.learners.clone()
    );

    for id in 0..=MAX_ID {
        let want = model.entries.get(&id).map(|&(value, data)| Entry::new(id, value, data));
        prop_assert_eq!(progress.try_get(&id).cloned(), want, "try_get({})", id);
        let is_voter = model.entries.contains_key(&id).then(|| model.voters.contains(&id));
        prop_assert_eq!(progress.is_voter(&id), is_voter, "is_voter({})", id);
    }
    Ok(())
}

/// A majority config of 1 to 7 of the IDs 1 to 8.
fn config_strategy() -> impl Strategy<Value = BTreeSet<u64>> {
    btree_set(1u64..=8, 1..=7)
}

/// One config, or a joint of two.
fn rule_strategy() -> impl Strategy<Value = Vec<BTreeSet<u64>>> {
    vec(config_strategy(), 1..=2)
}

/// Up to 3 learners, some of them also voters.
fn learners_strategy() -> impl Strategy<Value = Vec<u64>> {
    vec(1u64..=8, 0..=3)
}

/// Any ID, tracked or not.
fn id_strategy() -> impl Strategy<Value = u64> {
    0u64..=MAX_ID
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (id_strategy(), 0u64..=20).prop_map(|(id, value)| Step::IncreaseTo(id, value)),
        3 => (id_strategy(), 0u64..=3).prop_map(|(id, delta)| Step::UpdateProgress(id, delta)),
        2 => (id_strategy(), 0u64..=3, any::<u32>()).prop_map(|(id, delta, data)| Step::UpdateEntryWith(id, delta, data)),
        2 => (id_strategy(), 0u64..=8).prop_map(|(id, amount)| Step::ResetEntryWith(id, amount)),
        1 => (id_strategy(), any::<u32>()).prop_map(|(id, data)| Step::UpdateDataWith(id, data)),
        1 => (rule_strategy(), learners_strategy()).prop_map(|(rule, learners)| Step::Upgrade(rule, learners)),
    ]
}

proptest! {
    /// After each step, `VecProgress` matches the model: an update raises the accepted value to
    /// the brute-force value when that is greater, a reset keeps it, and an upgrade recomputes
    /// it. Initial progress values from 0 to 4 make ties common.
    #[test]
    fn prop_vec_progress_matches_the_model(
        rule in rule_strategy(),
        learners in learners_strategy(),
        initial in vec(0u64..=4, MAX_ID as usize + 1),
        steps in vec(step_strategy(), 0..=40),
    ) {
        let entry = |id: u64| Entry::new(id, initial[id as usize], 0);
        let mut progress = VecProgress::new(rule.clone(), learners.clone(), entry);
        let mut model = Model::new(rule, &learners, |id| (initial[id as usize], 0));
        check(&progress, &model)?;

        for step in &steps {
            progress = apply(progress, &mut model, step, &initial)?;
            check(&progress, &model)?;
        }
    }

    /// A candidate that counts votes as OpenRaft does, with `update_progress(id, true)`, wins
    /// exactly when its granters hold a read quorum, and for `Both` also a write quorum. A vote
    /// from outside the electorate returns `None`.
    #[test]
    fn prop_candidate_wins_once_its_granters_hold_a_quorum(
        read in rule_strategy(),
        write in rule_strategy(),
        both in any::<bool>(),
        votes in vec(id_strategy(), 0..=20),
    ) {
        let rule = if both {
            ReadOrBoth::Both(BothQuorums::new(read.clone(), write.clone()))
        } else {
            ReadOrBoth::Read(read.clone())
        };
        let electorate: BTreeSet<u64> = rule.ids().collect();
        let mut progress = VecProgress::<IdVal<u64, bool>, _>::new(rule, [], IdVal::new_default);
        prop_assert!(!*progress.quorum_accepted());

        let mut granters = BTreeSet::new();
        for id in votes {
            let got = progress.update_progress(&id, true).copied();
            if !electorate.contains(&id) {
                prop_assert_eq!(got, None, "vote from {} outside {:?}", id, electorate);
                continue;
            }
            granters.insert(id);
            let won = majority_of_each(&read, &granters) && (!both || majority_of_each(&write, &granters));
            prop_assert_eq!(got, Some(won), "granters {:?}", granters);
        }
    }
}
