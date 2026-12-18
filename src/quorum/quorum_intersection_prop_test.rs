//! Properties of quorum intersection: [`QuorumIntersection::intersects_with()`] never
//! contradicts [`verify_intersection()`], and `verify_intersection()` agrees with a check of
//! every pair of quorums.
//!
//! Rules use the IDs 1 to 8, so that `verify_intersection()` tries at most 2^8 splits.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Debug;
use std::num::NonZeroU64;
use std::sync::Arc;

use proptest::arbitrary::any;
use proptest::collection::vec;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Strategy;
use proptest::test_runner::TestCaseError;

use super::quorum_set_prop_test::Rule;
use super::quorum_set_prop_test::config_strategy;
use super::quorum_set_prop_test::explicit_strategy;
use super::quorum_set_prop_test::grid_strategy;
use super::quorum_set_prop_test::hierarchical_strategy;
use super::quorum_set_prop_test::joint_majority_strategy;
use super::quorum_set_prop_test::rule_strategy;
use super::quorum_set_prop_test::threshold_strategy;
use super::quorum_set_prop_test::threshold_weight_strategy;
use super::quorum_set_prop_test::weights_strategy;
use crate::quorum::ExplicitQuorumSet;
use crate::quorum::GridQuorumSet;
use crate::quorum::GridRule;
use crate::quorum::HierarchicalQuorumSet;
use crate::quorum::Joint;
use crate::quorum::QuorumIntersection;
use crate::quorum::QuorumSet;
use crate::quorum::ThresholdQuorumSet;
use crate::quorum::WeightedQuorumSet;
use crate::quorum::verify_intersection;

const MAX_ID: u64 = 8;

/// Two rules of a pair type that implements [`QuorumIntersection`].
#[derive(Debug, Clone)]
enum Pair {
    Majorities(BTreeSet<u64>, BTreeSet<u64>),
    JointMajorities(Vec<BTreeSet<u64>>, Vec<BTreeSet<u64>>),
    JointAndMajority(Vec<BTreeSet<u64>>, BTreeSet<u64>),
    Thresholds(ThresholdQuorumSet<u64>, ThresholdQuorumSet<u64>),
    Weighted(WeightedQuorumSet<u64>, WeightedQuorumSet<u64>),
    Explicit(ExplicitQuorumSet<u64>, ExplicitQuorumSet<u64>),
    Grids(GridQuorumSet<u64>, GridQuorumSet<u64>),
    Hierarchical(HierarchicalQuorumSet<u64>, HierarchicalQuorumSet<u64>),
    /// Joints of joint configs, whose rule checks can give no answer.
    Joints(Joint<Vec<BTreeSet<u64>>>, Joint<Vec<BTreeSet<u64>>>),
}

/// Checks the answer of `a.intersects_with(&b)` against `verify_intersection()`. An exact check
/// must answer, and a sufficient one never answers `Some(false)`.
fn check<A, B>(a: &A, b: &B, exact: bool, answers_false: bool) -> Result<(), TestCaseError>
where
    A: QuorumIntersection<B> + Debug,
    B: QuorumSet<Id = A::Id> + Debug,
    A::Id: Ord,
{
    let answer = a.intersects_with(b);
    let intersects = verify_intersection(a, b);
    match answer {
        Some(answer) => prop_assert_eq!(answer, intersects, "{:?} and {:?}", a, b),
        None => prop_assert!(
            !exact,
            "the exact check of {:?} and {:?} gives no answer",
            a,
            b
        ),
    }
    if !answers_false {
        prop_assert!(
            answer != Some(false),
            "{:?} and {:?} answer Some(false)",
            a,
            b
        );
    }
    Ok(())
}

/// Pairs of each type: independent rules, related ones that a sufficient check can prove, such
/// as a rule and its dual, and pairs on the boundary, which hold two disjoint quorums that one
/// more ID or one more unit of weight would rule out.
fn pair_strategy() -> impl Strategy<Value = Pair> {
    let threshold = (
        threshold_strategy(MAX_ID),
        threshold_strategy(MAX_ID),
        0u8..4,
    )
        .prop_map(|(a, b, how)| {
            let b = match how {
                0 => b,
                1 => a.dual().unwrap_or(b),
                // The quorum size one below the dual: two quorums can split the IDs between them.
                2 => {
                    let spare = (a.id_set().len() as u64).checked_sub(a.quorum_size());
                    let quorum_size = spare.and_then(NonZeroU64::new);
                    quorum_size.map_or(b, |quorum_size| {
                        ThresholdQuorumSet::new(quorum_size, Arc::clone(a.id_set()))
                    })
                }
                _ => a.clone(),
            };
            Pair::Thresholds(a, b)
        });
    let weighted = (
        weights_strategy(MAX_ID),
        weights_strategy(MAX_ID),
        threshold_weight_strategy(),
        threshold_weight_strategy(),
        0u8..3,
        any::<u64>(),
    )
        .prop_map(
            |(weights, other_weights, threshold, other_threshold, how, split)| {
                let (threshold, other_weights, other_threshold) = match how {
                    0 => (threshold, other_weights, other_threshold),
                    1 => (threshold, weights.clone(), other_threshold),
                    // The weights of the two sides of a split of the IDs: the thresholds sum to the
                    // total weight, and the two sides are disjoint quorums.
                    _ => match split_weights(&weights, split) {
                        Some((left, right)) => (left, weights.clone(), right),
                        None => (threshold, weights.clone(), other_threshold),
                    },
                };
                let a = WeightedQuorumSet::new(threshold, weights)
                    .expect("positive weights and threshold");
                let b = WeightedQuorumSet::new(other_threshold, other_weights)
                    .expect("positive weights and threshold");
                Pair::Weighted(a, b)
            },
        );
    let grid = (
        grid_strategy(MAX_ID),
        grid_strategy(MAX_ID),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(a, b, same_grid, full_row)| {
            let b = if same_grid {
                let rule = if full_row {
                    GridRule::FullRow
                } else {
                    GridRule::OnePerRow
                };
                GridQuorumSet::new(a.grid().to_vec(), rule).expect("the grid of `a`")
            } else {
                b
            };
            Pair::Grids(a, b)
        });
    let hierarchical = (
        hierarchical_strategy(MAX_ID),
        hierarchical_strategy(MAX_ID),
        0u8..3,
    )
        .prop_map(|(a, b, how)| {
            let b = match how {
                0 => b,
                1 => a.dual(),
                _ => a.clone(),
            };
            Pair::Hierarchical(a, b)
        });
    // Joints over all IDs, or one over the IDs 1 to 4 and one over 5 to 8, whose quorums are
    // disjoint unless a side has no quorum.
    let joints = vec(joint_majority_strategy(MAX_ID), 0..=2);
    let low_joints = vec(joint_majority_strategy(MAX_ID / 2), 0..=2);
    let shift = |joints: Vec<Vec<BTreeSet<u64>>>| -> Vec<Vec<BTreeSet<u64>>> {
        let shift_config =
            |config: &BTreeSet<u64>| config.iter().map(|id| id + MAX_ID / 2).collect();
        joints.iter().map(|configs| configs.iter().map(shift_config).collect()).collect()
    };
    let disjoint_joints = (low_joints.clone(), low_joints).prop_map(move |(a, b)| (a, shift(b)));

    prop_oneof![
        (config_strategy(MAX_ID), config_strategy(MAX_ID))
            .prop_map(|(a, b)| Pair::Majorities(a, b)),
        (
            joint_majority_strategy(MAX_ID),
            joint_majority_strategy(MAX_ID)
        )
            .prop_map(|(a, b)| Pair::JointMajorities(a, b)),
        (joint_majority_strategy(MAX_ID), config_strategy(MAX_ID))
            .prop_map(|(a, b)| Pair::JointAndMajority(a, b)),
        threshold,
        weighted,
        (explicit_strategy(MAX_ID), explicit_strategy(MAX_ID))
            .prop_map(|((a, _), (b, _))| Pair::Explicit(a, b)),
        grid,
        hierarchical,
        (joints.clone(), joints).prop_map(|(a, b)| Pair::Joints(Joint::new(a), Joint::new(b))),
        disjoint_joints.prop_map(|(a, b)| Pair::Joints(Joint::new(a), Joint::new(b))),
    ]
}

/// The weights of the IDs that the bits of `split` pick and of the rest, when both sides have
/// an ID and both weights fit a `u64`.
fn split_weights(weights: &BTreeMap<u64, u64>, split: u64) -> Option<(u64, u64)> {
    let picked = |i: usize| split & (1 << i) != 0;
    let (mut left, mut right) = (0u128, 0u128);
    for (i, weight) in weights.values().enumerate() {
        let side = if picked(i) { &mut left } else { &mut right };
        *side += u128::from(*weight);
    }
    let left = u64::try_from(left).ok().filter(|weight| *weight > 0)?;
    let right = u64::try_from(right).ok().filter(|weight| *weight > 0)?;
    Some((left, right))
}

/// Whether every quorum of `a` meets every quorum of `b`. Lists the quorums of each rule over
/// their IDs as bit masks, and tests every pair.
fn every_pair_meets(a: &Rule, b: &Rule) -> bool {
    let universe: BTreeSet<u64> = a.ids().chain(b.ids()).collect();
    let universe: Vec<u64> = universe.into_iter().collect();
    let quorums = |rule: &Rule| -> Vec<u64> {
        let masks = 0u64..1 << universe.len();
        masks
            .filter(|mask| {
                let held = universe.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0);
                rule.is_quorum(held.map(|(_, id)| id))
            })
            .collect()
    };
    let (a_quorums, b_quorums) = (quorums(a), quorums(b));
    a_quorums.iter().all(|a| b_quorums.iter().all(|b| a & b != 0))
}

proptest! {
    /// `Some(true)` from `intersects_with()` implies `verify_intersection()`, and `Some(false)`
    /// implies its negation. The checks of two majorities, two thresholds and two explicit
    /// lists are exact, and so is a grid check with a `FullRow` side: they never answer `None`.
    /// The weighted and hierarchical checks are sufficient: they never answer `Some(false)`.
    #[test]
    fn prop_intersects_with_never_contradicts_verify_intersection(pair in pair_strategy()) {
        match &pair {
            Pair::Majorities(a, b) => check(a, b, true, true)?,
            Pair::JointMajorities(a, b) => {
                check(a, b, a.len() <= 1 && b.len() <= 1, true)?;
            }
            Pair::JointAndMajority(a, b) => {
                check(a, b, a.len() <= 1, true)?;
                prop_assert_eq!(b.intersects_with(a), a.intersects_with(b), "the check is symmetric");
            }
            Pair::Thresholds(a, b) => check(a, b, true, true)?,
            Pair::Weighted(a, b) => check(a, b, false, false)?,
            Pair::Explicit(a, b) => check(a, b, true, true)?,
            Pair::Grids(a, b) => {
                let full_row = a.rule() == GridRule::FullRow || b.rule() == GridRule::FullRow;
                check(a, b, full_row, true)?;
            }
            Pair::Hierarchical(a, b) => check(a, b, false, false)?,
            Pair::Joints(a, b) => check(a, b, false, true)?,
        }
    }

    /// `verify_intersection()` agrees with a check of every pair of quorums, for rules of any
    /// type.
    #[test]
    fn prop_verify_intersection_checks_every_pair_of_quorums(a in rule_strategy(MAX_ID), b in rule_strategy(MAX_ID)) {
        prop_assert_eq!(verify_intersection(&a, &b), every_pair_meets(&a, &b), "{:?} and {:?}", a, b);
    }
}
