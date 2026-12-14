//! Reading and changing Cassandra's settings files in place: only the few
//! lines the helper owns change; comments and everything else stay.

/// Value of a top-level `key: value` line (unquoted), if set.
pub fn get(yaml: &str, key: &str) -> Option<String> {
    yaml.lines().find_map(|l| {
        let rest = l.strip_prefix(key)?.strip_prefix(':')?;
        let v = rest.split('#').next().unwrap_or("").trim().trim_matches('"').trim_matches('\'');
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// Set a top-level `key: value` line, uncommenting `# key:` if only that
/// exists, or appending it.
pub fn set(yaml: &str, key: &str, value: &str) -> String {
    let mut out = Vec::new();
    let mut done = false;
    for l in yaml.lines() {
        let bare = l.strip_prefix("# ").unwrap_or(l);
        let is_key = bare.strip_prefix(key).is_some_and(|r| r.starts_with(':'));
        if !done && is_key && (l == bare || !yaml.lines().any(|x| x.starts_with(&format!("{key}:")))) {
            out.push(format!("{key}: {value}"));
            done = true;
        } else {
            out.push(l.to_string());
        }
    }
    if !done {
        out.push(format!("{key}: {value}"));
    }
    out.join("\n") + "\n"
}

/// The seed list: the `- seeds: "a,b"` line under `seed_provider`.
pub fn seeds(yaml: &str) -> Vec<String> {
    yaml.lines()
        .find_map(|l| l.trim_start().strip_prefix("- seeds:"))
        .map(|v| {
            v.trim().trim_matches('"').split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
        })
        .unwrap_or_default()
}

pub fn set_seeds(yaml: &str, seeds: &[String]) -> Result<String, String> {
    let mut found = false;
    let out: Vec<String> = yaml
        .lines()
        .map(|l| match l.find("- seeds:") {
            Some(i) if !found && !l.trim_start().starts_with('#') => {
                found = true;
                format!("{}- seeds: \"{}\"", &l[..i], seeds.join(","))
            }
            _ => l.to_string(),
        })
        .collect();
    if !found {
        return Err("cassandra.yaml has no `- seeds:` line".into());
    }
    Ok(out.join("\n") + "\n")
}

/// `key=value` in cassandra-rackdc.properties.
pub fn prop(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('=').map(|v| v.trim().to_string()))
}

pub fn set_prop(text: &str, key: &str, value: &str) -> String {
    let mut done = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|l| {
            let t = l.trim().trim_start_matches('#').trim();
            if !done && t.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with('=')) {
                done = true;
                format!("{key}={value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !done {
        out.push(format!("{key}={value}"));
    }
    out.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "cluster_name: 'Test Cluster'\n# listen_address: localhost\nlisten_address: localhost\n# broadcast_address: 1.2.3.4\nseed_provider:\n  - class_name: org.apache.cassandra.locator.SimpleSeedProvider\n    parameters:\n      # seeds is actually a comma-delimited list of addresses.\n      - seeds: \"127.0.0.1:7000\"\n";

    #[test]
    fn keys() {
        assert_eq!(get(YAML, "cluster_name").as_deref(), Some("Test Cluster"));
        assert_eq!(get(YAML, "listen_address").as_deref(), Some("localhost"));
        assert_eq!(get(YAML, "broadcast_address"), None);
        let y = set(YAML, "listen_address", "10.0.0.5");
        assert_eq!(get(&y, "listen_address").as_deref(), Some("10.0.0.5"));
        assert!(y.contains("# listen_address: localhost"), "comment kept");
        let y = set(&y, "broadcast_address", "10.0.0.5");
        assert_eq!(get(&y, "broadcast_address").as_deref(), Some("10.0.0.5"));
        assert!(!y.contains("# broadcast_address"), "commented line reused");
        let y = set(&y, "rpc_address", "0.0.0.0");
        assert!(y.ends_with("rpc_address: 0.0.0.0\n"));
    }

    #[test]
    fn seed_list() {
        assert_eq!(seeds(YAML), ["127.0.0.1:7000"]);
        let y = set_seeds(YAML, &["10.0.0.1".into(), "10.0.0.2".into()]).unwrap();
        assert_eq!(seeds(&y), ["10.0.0.1", "10.0.0.2"]);
        assert!(y.contains("      - seeds: \"10.0.0.1,10.0.0.2\""));
        assert!(set_seeds("a: b\n", &[]).is_err());
    }

    #[test]
    fn rackdc() {
        let t = "# comment\ndc=dc1\nrack=rack1\n# prefer_local=true\n";
        assert_eq!(prop(t, "dc").as_deref(), Some("dc1"));
        let t = set_prop(t, "dc", "dc_write");
        let t = set_prop(&t, "rack", "rack2");
        assert_eq!(prop(&t, "dc").as_deref(), Some("dc_write"));
        assert_eq!(prop(&t, "rack").as_deref(), Some("rack2"));
    }
}
