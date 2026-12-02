// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Copy,
    Compute,
}

pub struct Node {
    pub engine: Engine,
    pub after: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submission {
    pub node: usize,
    pub signal: u64,
    pub wait_other: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidDependency,
    DuplicateDependency,
    Cycle,
}

/// Build a stable topological schedule. A node waits on the highest signal
/// among its direct cross-engine dependencies. Same-engine submissions are FIFO.
pub fn plan(nodes: &[Node]) -> Result<Vec<Submission>, Error> {
    let mut successors = vec![vec![]; nodes.len()];
    let mut unmet = vec![0; nodes.len()];
    for (index, node) in nodes.iter().enumerate() {
        let mut unique = BTreeSet::new();
        for &earlier in &node.after {
            if earlier >= nodes.len() || earlier == index {
                return Err(Error::InvalidDependency);
            }
            if !unique.insert(earlier) {
                return Err(Error::DuplicateDependency);
            }
            successors[earlier].push(index);
            unmet[index] += 1;
        }
    }

    let mut ready: BTreeSet<_> = (0..nodes.len()).filter(|&i| unmet[i] == 0).collect();
    let mut signals = vec![0; nodes.len()];
    let mut sequence = [0, 0];
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(node) = ready.pop_first() {
        let current = &nodes[node];
        let engine = usize::from(current.engine == Engine::Compute);
        sequence[engine] += 1;
        let signal = sequence[engine];
        signals[node] = signal;
        let wait_other = current
            .after
            .iter()
            .copied()
            .filter(|&earlier| nodes[earlier].engine != current.engine)
            .map(|earlier| signals[earlier])
            .max()
            .unwrap_or(0);
        order.push(Submission {
            node,
            signal,
            wait_other,
        });

        for &next in &successors[node] {
            unmet[next] -= 1;
            if unmet[next] == 0 {
                ready.insert(next);
            }
        }
    }
    if order.len() == nodes.len() {
        Ok(order)
    } else {
        Err(Error::Cycle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::{Compute, Copy};

    fn node(engine: Engine, after: &[usize]) -> Node {
        Node {
            engine,
            after: after.into(),
        }
    }

    #[test]
    fn resolves_forward_ids_and_waits_for_the_latest_foreign_fence() {
        let input = [
            node(Compute, &[1, 2]),
            node(Copy, &[]),
            node(Copy, &[1]),
            node(Compute, &[0]),
        ];
        let result = plan(&input).unwrap();
        assert_eq!(
            result,
            [
                Submission {
                    node: 1,
                    signal: 1,
                    wait_other: 0
                },
                Submission {
                    node: 2,
                    signal: 2,
                    wait_other: 0
                },
                Submission {
                    node: 0,
                    signal: 1,
                    wait_other: 2
                },
                Submission {
                    node: 3,
                    signal: 2,
                    wait_other: 0
                },
            ]
        );
    }

    #[test]
    fn rejects_cycles_and_invalid_dependencies_before_emitting_any_actions() {
        assert_eq!(
            plan(&[node(Copy, &[1]), node(Compute, &[0])]),
            Err(Error::Cycle)
        );
        assert_eq!(plan(&[node(Copy, &[7])]), Err(Error::InvalidDependency));
        assert_eq!(
            plan(&[node(Copy, &[]), node(Compute, &[0, 0])]),
            Err(Error::DuplicateDependency)
        );
    }
}
