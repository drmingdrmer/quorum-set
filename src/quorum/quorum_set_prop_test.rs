//! Properties of every quorum rule that the crate exports: the four rules of the [`QuorumSet`]
//! contract, and a direct definition of each rule type.
//!
//! [`Rule`], its strategies and [`accepts()`] are shared with the intersection and bridge
//! properties.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::num::NonZeroU64;

use proptest::arbitrary::any;
use proptest::collection::btree_map;
use proptest::collection::btree_set;
use proptest::collection::vec;
use proptest::option;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Just;
use proptest::strategy::Strategy;

use crate::Node;
use crate::QuorumTree;
use crate::quorum::BothQuorums;
use crate::quorum::ExplicitQuorumSet;
use crate::quorum::GridQuorumSet;
use crate::quorum::GridRule;
use crate::quorum::Group;
use crate::quorum::HierarchicalQuorumSet;
use crate::quorum::Joint;
use crate::quorum::QuorumSet;
use crate::quorum::ReadOrBoth;
use crate::quorum::ThresholdQuorumSet;
use crate::quorum::WeightedQuorumSet;

/// A rule of any type that the crate exports. A composite rule keeps its parts beside it, for
/// [`accepts()`].
#[derive(Debug, Clone)]
pub(super) enum Rule {
    Majority(BTreeSet<u64>),
    JointMajority(Vec<BTreeSet<u64>>),
    Threshold(ThresholdQuorumSet<u64>),
    Weighted(WeightedQuorumSet<u64>),
    /// The rule, and the quorums it was built from.
    Explicit(ExplicitQuorumSet<u64>, Vec<BTreeSet<u64>>),
    Grid(GridQuorumSet<u64>),
    Hierarchical(HierarchicalQuorumSet<u64>),
    Tree(QuorumTree<u64>),
    Joint(Joint<Rule>),
    /// The rule, and its read and write rules.
    Both(Box<BothQuorums<Rule, Rule>>, Box<[Rule; 2]>),
    /// The rule, its read rule, and its write rule for `Both`.
    ReadOrBoth(Box<ReadOrBoth<Rule, Rule>>, Box<(Rule, Option<Rule>)>),
}

impl Rule {
    fn both(read: Rule, write: Rule) -> Self {
        let rule = BothQuorums::new(read.clone(), write.clone());
        Rule::Both(Box::new(rule), Box::new([read, write]))
    }

    fn read_or_both(read: Rule, write: Option<Rule>) -> Self {
        let rule = match &write {
            None => ReadOrBoth::Read(read.clone()),
            Some(write) => ReadOrBoth::Both(BothQuorums::new(read.clone(), write.clone())),
        };
        Rule::ReadOrBoth(Box::new(rule), Box::new((read, write)))
    }
}

impl QuorumSet for Rule {
    type Id = u64;
    type Iter = std::collections::btree_set::IntoIter<u64>;

    fn is_quorum<'a, I>(&self, ids: I) -> bool
    where
        Self::Id: 'a,
        I: Iterator<Item = &'a Self::Id> + Clone,
    {
        match self {
            Rule::Majority(rule) => rule.is_quorum(ids),
            Rule::JointMajority(rule) => rule.is_quorum(ids),
            Rule::Threshold(rule) => rule.is_quorum(ids),
            Rule::Weighted(rule) => rule.is_quorum(ids),
            Rule::Explicit(rule, _) => rule.is_quorum(ids),
            Rule::Grid(rule) => rule.is_quorum(ids),
            Rule::Hierarchical(rule) => rule.is_quorum(ids),
            Rule::Tree(rule) => rule.is_quorum(ids),
            Rule::Joint(rule) => rule.is_quorum(ids),
            Rule::Both(rule, _) => rule.is_quorum(ids),
            Rule::ReadOrBoth(rule, _) => rule.is_quorum(ids),
        }
    }

    fn ids(&self) -> Self::Iter {
        let ids: BTreeSet<u64> = match self {
            Rule::Majority(rule) => rule.ids().collect(),
            Rule::JointMajority(rule) => rule.ids().collect(),
            Rule::Threshold(rule) => rule.ids().collect(),
            Rule::Weighted(rule) => rule.ids().collect(),
            Rule::Explicit(rule, _) => rule.ids().collect(),
            Rule::Grid(rule) => rule.ids().collect(),
            Rule::Hierarchical(rule) => rule.ids().collect(),
            Rule::Tree(rule) => rule.ids().collect(),
            Rule::Joint(rule) => rule.ids().collect(),
            Rule::Both(rule, _) => rule.ids().collect(),
            Rule::ReadOrBoth(rule, _) => rule.ids().collect(),
        };
        ids.into_iter()
    }
}

/// Whether `rule` accepts `ids`, by the definition of each rule type rather than its code.
pub(super) fn accepts(rule: &Rule, ids: &BTreeSet<u64>) -> bool {
    match rule {
        Rule::Majority(config) => majority(config, ids),
        Rule::JointMajority(configs) => {
            !configs.is_empty() && configs.iter().all(|config| majority(config, ids))
        }
        Rule::Threshold(rule) => {
            rule.id_set().intersection(ids).count() as u64 >= rule.quorum_size()
        }
        Rule::Weighted(rule) => {
            let held = rule.weights().iter().filter(|(id, _)| ids.contains(id));
            let weight: u128 = held.map(|(_, weight)| u128::from(*weight)).sum();
            weight >= u128::from(rule.threshold())
        }
        Rule::Explicit(_, quorums) => quorums.iter().any(|quorum| quorum.is_subset(ids)),
        Rule::Grid(rule) => match rule.rule() {
            GridRule::FullRow => {
                rule.grid().iter().any(|row| row.iter().all(|id| ids.contains(id)))
            }
            GridRule::OnePerRow => {
                rule.grid().iter().all(|row| row.iter().any(|id| ids.contains(id)))
            }
        },
        Rule::Hierarchical(rule) => reaches(rule.root(), ids),
        Rule::Tree(tree) => tree_accepts(tree, ids),
        Rule::Joint(joint) => {
            !joint.rules().is_empty() && joint.rules().iter().all(|rule| accepts(rule, ids))
        }
        Rule::Both(_, parts) => parts.iter().all(|part| accepts(part, ids)),
        Rule::ReadOrBoth(_, parts) => {
            accepts(&parts.0, ids) && parts.1.as_ref().is_none_or(|write| accepts(write, ids))
        }
    }
}

/// Whether `ids` holds more than half of `config`.
fn majority(config: &BTreeSet<u64>, ids: &BTreeSet<u64>) -> bool {
    2 * config.intersection(ids).count() > config.len()
}

/// Whether `ids` reaches `group`: its IDs that `ids` holds, plus its child groups that `ids`
/// reaches, number at least the group's quorum size.
fn reaches(group: &Group<u64>, ids: &BTreeSet<u64>) -> bool {
    let held = group.ids.intersection(ids).count();
    let reached = group.groups.values().filter(|child| reaches(child, ids)).count();
    (held + reached) as u64 >= group.quorum_size
}

/// Whether `ids` selects at least the quorum size of the children of `tree`: an ID child that
/// it holds, or a subtree that it selects.
fn tree_accepts(tree: &QuorumTree<u64>, ids: &BTreeSet<u64>) -> bool {
    let selected = tree.children().filter(|node| match node {
        Node::Id(id) => ids.contains(id),
        Node::Subtree(subtree) => tree_accepts(subtree, ids),
    });
    selected.count() as u64 >= tree.quorum_size()
}

/// The IDs that `rule` tracks: every ID it is built from, except the IDs of an explicit quorum
/// that holds another listed quorum.
pub(super) fn expected_ids(rule: &Rule) -> BTreeSet<u64> {
    match rule {
        Rule::Majority(config) => config.clone(),
        Rule::JointMajority(configs) => configs.iter().flatten().copied().collect(),
        Rule::Threshold(rule) => rule.id_set().as_ref().clone(),
        Rule::Weighted(rule) => rule.weights().keys().copied().collect(),
        Rule::Explicit(_, quorums) => minimal(quorums).into_iter().flatten().collect(),
        Rule::Grid(rule) => rule.grid().iter().flatten().copied().collect(),
        Rule::Hierarchical(rule) => group_ids(rule.root()),
        Rule::Tree(tree) => tree_ids(tree),
        Rule::Joint(joint) => joint.rules().iter().flat_map(expected_ids).collect(),
        Rule::Both(_, parts) => parts.iter().flat_map(expected_ids).collect(),
        Rule::ReadOrBoth(_, parts) => {
            let (read, write) = parts.as_ref();
            write.iter().chain([read]).flat_map(expected_ids).collect()
        }
    }
}

/// The listed quorums that hold no other listed quorum, each once.
fn minimal(quorums: &[BTreeSet<u64>]) -> BTreeSet<BTreeSet<u64>> {
    let holds_another = |quorum: &BTreeSet<u64>| {
        quorums.iter().any(|other| other != quorum && other.is_subset(quorum))
    };
    quorums.iter().filter(|quorum| !holds_another(quorum)).cloned().collect()
}

fn group_ids(group: &Group<u64>) -> BTreeSet<u64> {
    let below = group.groups.values().flat_map(group_ids);
    group.ids.iter().copied().chain(below).collect()
}

fn tree_ids(tree: &QuorumTree<u64>) -> BTreeSet<u64> {
    let ids = tree.children().flat_map(|node| match node {
        Node::Id(id) => BTreeSet::from([*id]),
        Node::Subtree(subtree) => tree_ids(subtree),
    });
    ids.collect()
}

/// A majority config of up to 7 of the IDs 1 to `max_id`; an empty one accepts nothing.
pub(super) fn config_strategy(max_id: u64) -> impl Strategy<Value = BTreeSet<u64>> + Clone {
    btree_set(1..=max_id, 0..=7.min(max_id as usize))
}

/// Up to 3 majority configs; an empty list accepts nothing.
pub(super) fn joint_majority_strategy(
    max_id: u64,
) -> impl Strategy<Value = Vec<BTreeSet<u64>>> + Clone {
    vec(config_strategy(max_id), 0..=3)
}

/// A quorum size of 1 to 8 over up to 7 IDs; a size above the ID count accepts nothing.
pub(super) fn threshold_strategy(
    max_id: u64,
) -> impl Strategy<Value = ThresholdQuorumSet<u64>> + Clone {
    (1u64..=8, config_strategy(max_id)).prop_map(|(quorum_size, ids)| {
        let quorum_size = NonZeroU64::new(quorum_size).expect("1 to 8");
        ThresholdQuorumSet::new(quorum_size, ids)
    })
}

/// Weights of up to 6 IDs, mostly from 1 to 5, sometimes near `u64::MAX`, so that sums saturate.
pub(super) fn weights_strategy(max_id: u64) -> impl Strategy<Value = BTreeMap<u64, u64>> + Clone {
    let weight = prop_oneof![4 => 1u64..=5, 1 => u64::MAX / 2..=u64::MAX];
    btree_map(1..=max_id, weight, 0..=6)
}

/// A threshold, mostly from 1 to 20.
pub(super) fn threshold_weight_strategy() -> impl Strategy<Value = u64> + Clone {
    prop_oneof![4 => 1u64..=20, 1 => 1u64..=u64::MAX]
}

pub(super) fn weighted_strategy(
    max_id: u64,
) -> impl Strategy<Value = WeightedQuorumSet<u64>> + Clone {
    (threshold_weight_strategy(), weights_strategy(max_id)).prop_map(|(threshold, weights)| {
        WeightedQuorumSet::new(threshold, weights).expect("positive weights and threshold")
    })
}

/// Up to 4 listed quorums of 1 to 4 IDs, with the list they are built from.
pub(super) fn explicit_strategy(
    max_id: u64,
) -> impl Strategy<Value = (ExplicitQuorumSet<u64>, Vec<BTreeSet<u64>>)> + Clone {
    vec(btree_set(1..=max_id, 1..=4), 0..=4).prop_map(|quorums| {
        let rule = ExplicitQuorumSet::new(quorums.clone()).expect("no empty quorum");
        (rule, quorums)
    })
}

/// A grid of up to 3 by 3 distinct IDs that fits in the IDs 1 to `max_id`, with either rule.
pub(super) fn grid_strategy(max_id: u64) -> impl Strategy<Value = GridQuorumSet<u64>> + Clone {
    let ids: Vec<u64> = (1..=max_id).collect();
    (
        1usize..=3,
        1usize..=3,
        Just(ids).prop_shuffle(),
        any::<bool>(),
    )
        .prop_filter("the grid fits the IDs", move |(rows, columns, _, _)| {
            (rows * columns) as u64 <= max_id
        })
        .prop_map(|(rows, columns, ids, full_row)| {
            let grid = ids.chunks(columns).take(rows).map(<[u64]>::to_vec).collect();
            let rule = if full_row {
                GridRule::FullRow
            } else {
                GridRule::OnePerRow
            };
            GridQuorumSet::new(grid, rule).expect("a rectangle of distinct IDs")
        })
}

/// A tree of groups up to three levels deep. The root holds up to 2 IDs and up to 3 child groups;
/// each child holds 1 or 2 IDs and maybe a group of 1 or 2 IDs. The IDs come from a shuffled
/// pool, so that each belongs to one group, and a child that the pool cannot fill is dropped.
pub(super) fn hierarchical_strategy(
    max_id: u64,
) -> impl Strategy<Value = HierarchicalQuorumSet<u64>> + Clone {
    let ids: Vec<u64> = (1..=max_id).collect();
    let child = (
        1usize..=2,
        option::of(1usize..=2),
        any::<u64>(),
        any::<u64>(),
    );
    (
        Just(ids).prop_shuffle(),
        0usize..=2,
        vec(child, 0..=3),
        any::<u64>(),
    )
        .prop_map(|(pool, direct, children, raw_size)| {
            let mut pool = pool.into_iter();
            let mut take = |count: usize| -> Option<BTreeSet<u64>> {
                let ids: BTreeSet<u64> = pool.by_ref().take(count).collect();
                (ids.len() == count).then_some(ids)
            };

            let direct = if children.is_empty() {
                direct.max(1)
            } else {
                direct
            };
            let direct_ids = take(direct).expect("the pool holds at least 2 IDs");

            let mut groups = BTreeMap::new();
            for (i, (own, grandchild, raw_own, raw_grandchild)) in children.into_iter().enumerate()
            {
                let Some(own_ids) = take(own) else {
                    break;
                };
                let mut child = Group::of_ids(0, own_ids);
                if let Some(ids) = grandchild.and_then(&mut take) {
                    let quorum_size = 1 + raw_grandchild % ids.len() as u64;
                    child.groups.insert("grandchild".to_string(), Group::of_ids(quorum_size, ids));
                }
                child.quorum_size = 1 + raw_own % (child.ids.len() + child.groups.len()) as u64;
                groups.insert(format!("child{i}"), child);
            }

            let member_count = (direct_ids.len() + groups.len()) as u64;
            let root = Group {
                quorum_size: 1 + raw_size % member_count,
                ids: direct_ids,
                groups,
            };
            HierarchicalQuorumSet::new(root).expect("non-empty groups of distinct IDs")
        })
}

/// A quorum tree up to three levels deep. The root has up to 3 ID children and up to 3
/// subtrees; each subtree has 1 to 3 ID children and maybe a subtree of 1 or 2 IDs. An ID may
/// appear in more than one subtree.
pub(super) fn tree_strategy(max_id: u64) -> impl Strategy<Value = QuorumTree<u64>> + Clone {
    let leaf = (btree_set(1..=max_id, 1..=2), any::<u64>());
    let subtree = (btree_set(1..=max_id, 1..=3), option::of(leaf), any::<u64>());
    (
        btree_set(1..=max_id, 0..=3),
        vec(subtree, 0..=3),
        any::<u64>(),
    )
        .prop_map(|(ids, subtrees, raw_size)| {
            let subtrees: BTreeSet<QuorumTree<u64>> = subtrees
                .into_iter()
                .map(|(ids, leaf, raw_size)| {
                    let mut nodes: Vec<Node<u64>> = ids.into_iter().map(Node::Id).collect();
                    if let Some((ids, raw_size)) = leaf {
                        nodes.push(Node::Subtree(tree(
                            ids.into_iter().map(Node::Id).collect(),
                            raw_size,
                        )));
                    }
                    tree(nodes, raw_size)
                })
                .collect();

            let mut nodes: Vec<Node<u64>> = ids
                .into_iter()
                .map(Node::Id)
                .chain(subtrees.into_iter().map(Node::Subtree))
                .collect();
            if nodes.is_empty() {
                nodes.push(Node::Id(1));
            }
            tree(nodes, raw_size)
        })
}

/// A tree over the distinct `nodes`, with a quorum size that `raw_size` picks from 1 to their
/// count.
fn tree(nodes: Vec<Node<u64>>, raw_size: u64) -> QuorumTree<u64> {
    let quorum_size = 1 + raw_size % nodes.len() as u64;
    QuorumTree::new(quorum_size, nodes).expect("distinct children and a quorum size that fits")
}

/// A rule of any type over the IDs 1 to `max_id`: a basic rule, or a `Joint`, `BothQuorums` or
/// `ReadOrBoth` of up to two levels of rules.
pub(super) fn rule_strategy(max_id: u64) -> impl Strategy<Value = Rule> {
    let basic = prop_oneof![
        config_strategy(max_id).prop_map(Rule::Majority),
        joint_majority_strategy(max_id).prop_map(Rule::JointMajority),
        threshold_strategy(max_id).prop_map(Rule::Threshold),
        weighted_strategy(max_id).prop_map(Rule::Weighted),
        explicit_strategy(max_id).prop_map(|(rule, quorums)| Rule::Explicit(rule, quorums)),
        grid_strategy(max_id).prop_map(Rule::Grid),
        hierarchical_strategy(max_id).prop_map(Rule::Hierarchical),
        tree_strategy(max_id).prop_map(Rule::Tree),
    ];
    basic.prop_recursive(2, 8, 3, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..=3).prop_map(|rules| Rule::Joint(Joint::new(rules))),
            (inner.clone(), inner.clone()).prop_map(|(read, write)| Rule::both(read, write)),
            (inner.clone(), option::of(inner))
                .prop_map(|(read, write)| Rule::read_or_both(read, write)),
        ]
    })
}

proptest! {
    /// Every rule meets the four rules of the `QuorumSet` contract, and agrees with its
    /// definition. Each candidate set has up to 16 IDs from 0 to 14, with repeats; the rules use
    /// only the IDs 1 to 12.
    #[test]
    fn prop_every_rule_keeps_the_quorum_set_contract(
        rule in rule_strategy(12),
        candidates in vec(vec(0u64..=14, 0..=16), 1..=8),
    ) {
        let ids = expected_ids(&rule);
        prop_assert_eq!(rule.ids().collect::<BTreeSet<_>>(), ids.clone(), "ids() of {:?}", rule);
        prop_assert!(!rule.is_quorum([].iter()), "{:?} accepts the empty set", rule);

        for candidate in &candidates {
            let set: BTreeSet<u64> = candidate.iter().copied().collect();
            let accepted = rule.is_quorum(candidate.iter());
            prop_assert_eq!(accepted, accepts(&rule, &set), "{:?} on {:?}", rule, candidate);
            prop_assert_eq!(rule.is_quorum(set.iter()), accepted, "repeats of {:?}", candidate);

            let tracked: Vec<u64> = set.intersection(&ids).copied().collect();
            prop_assert_eq!(rule.is_quorum(tracked.iter()), accepted, "untracked IDs of {:?}", candidate);

            if !accepted {
                continue;
            }
            for id in &ids {
                let mut larger = set.clone();
                larger.insert(*id);
                prop_assert!(rule.is_quorum(larger.iter()), "{:?} accepts {:?} but not with {}", rule, set, id);
            }
        }
    }

    /// A weighted rule sums the weights of a set without overflow: the weights here lie near
    /// `u64::MAX`, and the threshold is often above any one of them.
    #[test]
    fn prop_weighted_rule_sums_without_overflow(
        weights in btree_map(1u64..=6, u64::MAX / 4..=u64::MAX, 1..=6),
        threshold in u64::MAX / 2..=u64::MAX,
        candidates in vec(btree_set(1u64..=6, 0..=6), 1..=8),
    ) {
        let rule = WeightedQuorumSet::new(threshold, weights).expect("positive weights and threshold");
        let rule = Rule::Weighted(rule);
        for candidate in &candidates {
            prop_assert_eq!(rule.is_quorum(candidate.iter()), accepts(&rule, candidate), "{:?} on {:?}", rule, candidate);
        }
    }

    /// `ExplicitQuorumSet::new()` refuses a list that holds an empty quorum, and otherwise keeps
    /// exactly the listed quorums that hold no other listed quorum, sorted.
    #[test]
    fn prop_explicit_quorum_set_keeps_the_minimal_quorums(quorums in vec(btree_set(1u64..=12, 0..=4), 0..=6)) {
        let has_empty = quorums.iter().any(BTreeSet::is_empty);
        match ExplicitQuorumSet::new(quorums.clone()) {
            None => prop_assert!(has_empty, "{:?} is refused", quorums),
            Some(rule) => {
                prop_assert!(!has_empty, "{:?} is accepted", quorums);
                let want: Vec<BTreeSet<u64>> = minimal(&quorums).into_iter().collect();
                prop_assert_eq!(rule.quorums(), want.as_slice());
            }
        }
    }
}
