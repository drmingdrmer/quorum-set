//! Properties of [`QuorumBridge::joint_with()`], which builds the joint quorum set of a
//! membership change.
//!
//! Rules use the IDs 1 to 8, so that `verify_intersection()` tries at most 2^8 splits.

use std::collections::BTreeSet;
use std::fmt::Debug;

use proptest::collection::vec;
use proptest::option;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Strategy;
use proptest::test_runner::TestCaseError;

use super::quorum_set_prop_test::Rule;
use super::quorum_set_prop_test::config_strategy;
use super::quorum_set_prop_test::hierarchical_strategy;
use super::quorum_set_prop_test::joint_majority_strategy;
use super::quorum_set_prop_test::rule_strategy;
use super::quorum_set_prop_test::threshold_strategy;
use crate::quorum::Joint;
use crate::quorum::QuorumBridge;
use crate::quorum::QuorumSet;
use crate::quorum::verify_intersection;

const MAX_ID: u64 = 8;

/// Checks that `joint` accepts each candidate exactly when both `a` and `b` accept it.
fn check_joint<A, B, X>(
    a: &A,
    b: &B,
    joint: &X,
    candidates: &[Vec<u64>],
) -> Result<(), TestCaseError>
where
    A: QuorumSet<Id = u64> + Debug,
    B: QuorumSet<Id = u64> + Debug,
    X: QuorumSet<Id = u64> + Debug,
{
    for candidate in candidates {
        let both = a.is_quorum(candidate.iter()) && b.is_quorum(candidate.iter());
        let accepted = joint.is_quorum(candidate.iter());
        prop_assert_eq!(
            accepted,
            both,
            "{:?}, the joint of {:?} and {:?}, on {:?}",
            joint,
            a,
            b,
            candidate
        );
    }
    Ok(())
}

/// Checks the five relations that the [`QuorumBridge`] docs list for the joint of an old and a
/// new membership, each a read rule and a write rule whose quorums intersect.
fn check_joint_membership<Q>(old: (Q, Q), new: (Q, Q)) -> Result<(), TestCaseError>
where Q: QuorumSet<Id = u64> + QuorumBridge<Q> + Clone + Debug {
    let (old_read, old_write) = old;
    let (new_read, new_write) = new;
    prop_assert!(
        verify_intersection(&old_read, &old_write),
        "old: {:?} and {:?}",
        old_read,
        old_write
    );
    prop_assert!(
        verify_intersection(&new_read, &new_write),
        "new: {:?} and {:?}",
        new_read,
        new_write
    );

    let joint_read = old_read.joint_with(new_read.clone());
    let joint_write = old_write.joint_with(new_write.clone());
    let relations = [
        ("old read ~ joint write", &old_read, &joint_write),
        ("old write ~ joint read", &old_write, &joint_read),
        ("joint read ~ new write", &joint_read, &new_write),
        ("joint write ~ new read", &joint_write, &new_read),
        ("joint read ~ joint write", &joint_read, &joint_write),
    ];
    for (relation, a, b) in relations {
        prop_assert!(
            verify_intersection(a, b),
            "{}: {:?} and {:?}",
            relation,
            a,
            b
        );
    }
    Ok(())
}

/// Candidate sets of up to 10 IDs from 0 to 9, with repeats.
fn candidates_strategy() -> impl Strategy<Value = Vec<Vec<u64>>> {
    vec(vec(0u64..=9, 0..=10), 1..=8)
}

/// Joint configs for reading, and the same configs, maybe with one more, for writing. A read
/// quorum and a write quorum meet in a majority of the first config.
fn config_membership_strategy() -> impl Strategy<Value = (Vec<BTreeSet<u64>>, Vec<BTreeSet<u64>>)> {
    (
        vec(config_strategy(MAX_ID), 1..=2),
        option::of(config_strategy(MAX_ID)),
    )
        .prop_map(|(read, extra)| {
            let mut write = read.clone();
            write.extend(extra);
            (read, write)
        })
}

/// A threshold rule and its dual, or a group tree and its dual. A threshold rule with no
/// quorum has no dual, and stands in for it.
fn rule_membership_strategy() -> impl Strategy<Value = (Rule, Rule)> {
    prop_oneof![
        threshold_strategy(MAX_ID).prop_map(|read| {
            let write = read.dual().unwrap_or_else(|| read.clone());
            (Rule::Threshold(read), Rule::Threshold(write))
        }),
        hierarchical_strategy(MAX_ID).prop_map(|read| {
            let write = read.dual();
            (Rule::Hierarchical(read), Rule::Hierarchical(write))
        }),
    ]
}

proptest! {
    /// A set is a quorum of `a.joint_with(b)` exactly when it is a quorum of both `a` and `b`:
    /// for two joint configs, a joint config and a flat one, and two joints of rules of any
    /// type. An empty side gives a joint that accepts nothing.
    #[test]
    fn prop_joint_accepts_the_quorums_of_both(
        a in joint_majority_strategy(MAX_ID),
        b in joint_majority_strategy(MAX_ID),
        config in config_strategy(MAX_ID),
        rules_a in vec(rule_strategy(MAX_ID), 0..=2),
        rules_b in vec(rule_strategy(MAX_ID), 0..=2),
        candidates in candidates_strategy(),
    ) {
        check_joint(&a, &b, &a.joint_with(b.clone()), &candidates)?;
        check_joint(&a, &config, &a.joint_with(config.clone()), &candidates)?;

        let (a, b) = (Joint::new(rules_a), Joint::new(rules_b));
        check_joint(&a, &b, &a.joint_with(b.clone()), &candidates)?;
    }

    /// When `read ~ write` holds in the old and in the new membership, the joint membership
    /// keeps the five relations that the `QuorumBridge` docs list: for joint configs, as OpenRaft
    /// uses them, and for joints of threshold and group rules.
    #[test]
    fn prop_joint_membership_keeps_quorum_intersection(
        old in config_membership_strategy(),
        new in config_membership_strategy(),
        old_rules in rule_membership_strategy(),
        new_rules in rule_membership_strategy(),
    ) {
        check_joint_membership(old, new)?;

        let joint = |(read, write): (Rule, Rule)| (Joint::new([read]), Joint::new([write]));
        check_joint_membership(joint(old_rules), joint(new_rules))?;
    }
}
