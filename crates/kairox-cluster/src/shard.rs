//! Series to shard to node.
//!
//! A series (metric name plus its full tag set) hashes to one of
//! [`VIRTUAL_SHARDS`] shards. Each shard belongs to the shard-owning node
//! with the highest rendezvous score `hash(node_id, shard)`, so when a node
//! joins or leaves only the shards it gains or loses move (about 1/n of
//! them), and every node computes the same map from the same member list
//! without asking anyone.

use crate::VIRTUAL_SHARDS;
use kairox_core::Tags;
use twox_hash::XxHash3_64;

/// The shard of a series. Tag order does not matter (`Tags` is sorted).
pub fn shard_of(metric: &str, tags: &Tags) -> u16 {
    let mut h = XxHash3_64::with_seed(0);
    use std::hash::Hasher;
    h.write(metric.as_bytes());
    for (k, v) in tags {
        h.write(&[0]);
        h.write(k.as_bytes());
        h.write(&[1]);
        h.write(v.as_bytes());
    }
    (h.finish() % u64::from(VIRTUAL_SHARDS)) as u16
}

fn score(node: &str, shard: u16) -> u64 {
    let mut b = Vec::with_capacity(node.len() + 2);
    b.extend_from_slice(node.as_bytes());
    b.extend_from_slice(&shard.to_be_bytes());
    XxHash3_64::oneshot_with_seed(0x6b61_6972_6f78, &b)
}

/// Rendezvous score of `candidate` as the WAL replication peer of `origin`.
pub(crate) fn pair_score(origin: &str, candidate: &str) -> u64 {
    let mut b = Vec::with_capacity(origin.len() + candidate.len() + 1);
    b.extend_from_slice(origin.as_bytes());
    b.push(0xff);
    b.extend_from_slice(candidate.as_bytes());
    XxHash3_64::oneshot_with_seed(0x7265_706c, &b)
}

/// Which node owns each shard, for one set of shard-owning nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardMap {
    /// Owning nodes, sorted by id.
    nodes: Vec<String>,
    /// `owner[shard]` indexes `nodes`.
    owner: Vec<u16>,
}

impl ShardMap {
    /// The map for `nodes` (ids; order and duplicates do not matter).
    /// With no nodes every shard is unowned.
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(nodes: I) -> ShardMap {
        let mut nodes: Vec<String> = nodes.into_iter().map(Into::into).collect();
        nodes.sort();
        nodes.dedup();
        let owner = if nodes.is_empty() {
            Vec::new()
        } else {
            (0..VIRTUAL_SHARDS)
                .map(|s| {
                    // Ties (practically impossible) go to the smaller id.
                    let mut best = 0usize;
                    let mut best_score = score(&nodes[0], s);
                    for (i, n) in nodes.iter().enumerate().skip(1) {
                        let sc = score(n, s);
                        if sc > best_score {
                            best = i;
                            best_score = sc;
                        }
                    }
                    best as u16
                })
                .collect()
        };
        ShardMap { nodes, owner }
    }

    pub fn nodes(&self) -> &[String] {
        &self.nodes
    }

    /// The node owning `shard`, or `None` when no node owns shards.
    pub fn owner(&self, shard: u16) -> Option<&str> {
        self.owner.get(usize::from(shard)).map(|&i| self.nodes[usize::from(i)].as_str())
    }

    /// The node owning the series.
    pub fn owner_of(&self, metric: &str, tags: &Tags) -> Option<&str> {
        self.owner(shard_of(metric, tags))
    }

    /// Shards per node, in [`ShardMap::nodes`] order.
    pub fn counts(&self) -> Vec<usize> {
        let mut c = vec![0; self.nodes.len()];
        for &o in &self.owner {
            c[usize::from(o)] += 1;
        }
        c
    }

    /// `owner[shard]` as indexes into [`ShardMap::nodes`] (empty when unowned).
    pub fn owners(&self) -> &[u16] {
        &self.owner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(p: &[(&str, &str)]) -> Tags {
        p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn shards_are_stable_and_spread() {
        let t = tags(&[("host", "a"), ("dc", "x")]);
        assert_eq!(shard_of("cpu", &t), shard_of("cpu", &tags(&[("dc", "x"), ("host", "a")])));
        assert_ne!(shard_of("cpu", &t), shard_of("cpu", &tags(&[("host", "b"), ("dc", "x")])));
        // Separators: ("ab","c") and ("a","bc") differ.
        assert_ne!(shard_of("m", &tags(&[("ab", "c")])), shard_of("m", &tags(&[("a", "bc")])));
        let mut seen = std::collections::HashSet::new();
        for i in 0..20_000 {
            seen.insert(shard_of("m", &tags(&[("i", &i.to_string())])));
        }
        assert!(seen.len() > 4000, "{} shards used", seen.len());
    }

    #[test]
    fn rendezvous_moves_only_what_it_must() {
        let three = ShardMap::new(["a", "b", "c"]);
        let counts = three.counts();
        assert_eq!(counts.iter().sum::<usize>(), VIRTUAL_SHARDS as usize);
        for c in &counts {
            assert!((1200..1530).contains(c), "uneven: {counts:?}");
        }
        assert_eq!(ShardMap::new(["c", "a", "b", "a"]), three, "order and duplicates do not matter");

        // A fourth node takes about a quarter, only from the others.
        let four = ShardMap::new(["a", "b", "c", "d"]);
        let mut moved = 0;
        for s in 0..VIRTUAL_SHARDS {
            if three.owner(s) != four.owner(s) {
                assert_eq!(four.owner(s), Some("d"));
                moved += 1;
            }
        }
        assert!((850..1200).contains(&moved), "{moved} moved");

        // Losing a node moves only its shards.
        let two = ShardMap::new(["a", "c"]);
        for s in 0..VIRTUAL_SHARDS {
            if three.owner(s) != Some("b") {
                assert_eq!(three.owner(s), two.owner(s));
            }
        }
        assert_eq!(ShardMap::new(Vec::<String>::new()).owner(5), None);
    }
}
