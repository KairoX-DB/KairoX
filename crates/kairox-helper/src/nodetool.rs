//! Reading `nodetool` output.

use serde::{Deserialize, Serialize};

/// One Cassandra server as `nodetool status` lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub address: String,
    pub datacenter: String,
    pub rack: String,
    /// `UN` up and normal, `UJ` up and joining, `UL` leaving, `DN` down...
    pub state: String,
    /// As Cassandra prints it, e.g. `3.19 GiB`.
    pub load: String,
    pub host_id: String,
}

pub fn status(out: &str) -> Vec<Node> {
    let mut dc = String::new();
    let mut nodes = Vec::new();
    for l in out.lines() {
        if let Some(d) = l.strip_prefix("Datacenter:") {
            dc = d.trim().to_string();
            continue;
        }
        let f: Vec<&str> = l.split_whitespace().collect();
        let Some(state) = f.first().filter(|s| s.len() == 2 && s.chars().all(|c| "UDNLJM".contains(c))) else {
            continue;
        };
        // State Address Load(2 words) Tokens Owns HostId Rack
        if f.len() < 8 {
            continue;
        }
        nodes.push(Node {
            address: f[1].to_string(),
            datacenter: dc.clone(),
            rack: f[f.len() - 1].to_string(),
            state: state.to_string(),
            load: format!("{} {}", f[2], f[3]),
            host_id: f[f.len() - 2].to_string(),
        });
    }
    nodes
}

/// Data moving between Cassandra servers, from `nodetool netstats`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Streams {
    /// `NORMAL`, `JOINING`, `LEAVING`, `DECOMMISSIONED`...
    pub mode: String,
    pub receive_total: u64,
    pub received: u64,
    pub send_total: u64,
    pub sent: u64,
}

fn num_before(s: &str, word: &str) -> Option<u64> {
    let i = s.find(word)?;
    s[..i].split_whitespace().last()?.trim_matches(',').parse().ok()
}

pub fn netstats(out: &str) -> Streams {
    let mut s = Streams::default();
    for l in out.lines() {
        let t = l.trim();
        if let Some(m) = t.strip_prefix("Mode:") {
            s.mode = m.trim().to_string();
        }
        for (verb, done, total, got) in [
            ("Receiving", "Already received", &mut s.receive_total, &mut s.received),
            ("Sending", "Already sent", &mut s.send_total, &mut s.sent),
        ] {
            if t.starts_with(verb)
                && let Some((head, tail)) = t.split_once(done)
            {
                *total += num_before(head, "bytes total").unwrap_or(0);
                *got += num_before(tail, "bytes total").unwrap_or(0);
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status() {
        let out = "Datacenter: dc_write\n=======================\nStatus=Up/Down\n|/ State=Normal/Leaving/Joining/Moving\n--  Address      Load      Tokens  Owns  Host ID                               Rack \nUN  172.16.0.43  3.19 GiB  16      ?     e7fc9d42-01df-4639-8eec-370083c202b1  rack3\nUJ  172.16.0.44  120 KiB   16      ?     913c6ae7-a73a-4496-89f0-31c7f8603178  rack4\n\nNote: Non-system keyspaces...\n";
        let n = status(out);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].address, "172.16.0.43");
        assert_eq!(n[0].load, "3.19 GiB");
        assert_eq!(n[0].rack, "rack3");
        assert_eq!(n[0].datacenter, "dc_write");
        assert_eq!(n[1].state, "UJ");
        assert_eq!(n[1].host_id, "913c6ae7-a73a-4496-89f0-31c7f8603178");
    }

    #[test]
    fn parses_netstats() {
        let out = "Mode: JOINING\nBootstrap 1b8d\n    /172.16.0.11\n        Receiving 79 files, 1663193744 bytes total. Already received 3 files (3.80%), 2213467 bytes total (0.13%)\n    /172.16.0.42\n        Receiving 10 files, 1000 bytes total. Already received 1 files (10.00%), 100 bytes total (10.00%)\nRead Repair Statistics:\n";
        let s = netstats(out);
        assert_eq!(s.mode, "JOINING");
        assert_eq!(s.receive_total, 1663194744);
        assert_eq!(s.received, 2213567);
        assert_eq!(s.send_total, 0);
    }
}
