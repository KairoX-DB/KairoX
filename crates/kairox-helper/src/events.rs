//! Installing the optional KairoX Events add-on (ADR 0025): one container,
//! always the same image name, container name and folder. The caller chooses
//! only its version and the settings in [`Install`], so this can't be used
//! to run anything else.

use crate::docker::{Docker, encode};
use crate::{Job, now_ms};
use hyper::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const IMAGE: &str = "ghcr.io/kairox-db/kairox-events";
const NAME: &str = "kairox-events";
/// The version before, kept until the new one runs.
const OLD: &str = "kairox-events-old";
const VOLUME: &str = "kairox-events";
const LABEL: &str = "kairox.addon";

const QUICK: Duration = Duration::from_secs(30);
const PULL: Duration = Duration::from_secs(1800);

#[derive(Clone, Serialize, Deserialize)]
pub struct Install {
    /// Image tag, such as `0.1.0` or `latest`.
    pub version: String,
    /// Shared by KairoX and the add-on.
    pub token: String,
    pub cassandra: Vec<String>,
    pub keyspace: String,
    #[serde(default)]
    pub datacenter: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    /// Most disk space for events waiting for Cassandra.
    pub buffer_mb: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub installed: bool,
    pub running: bool,
    /// Image tag of the container.
    pub version: String,
    pub buffer_mb: Option<u32>,
    /// The last install or removal.
    pub job: Option<Job>,
}

pub struct Events {
    pub image: String,
    job: Mutex<Option<Job>>,
}

fn check(i: &Install) -> Result<(), String> {
    let tag = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    if i.version.is_empty() || i.version.len() > 128 || i.version.starts_with(['.', '-']) || !i.version.chars().all(tag)
    {
        return Err(format!("not a version: {:?}", i.version));
    }
    if i.token.len() < 32 {
        return Err("the token is too short".into());
    }
    if !(16..=1_048_576).contains(&i.buffer_mb) {
        return Err("the disk buffer must be 16 MB to 1 TB".into());
    }
    Ok(())
}

fn container(image: &str, i: &Install) -> Value {
    let mut env = vec![
        format!("KAIROX_EVENTS_TOKEN={}", i.token),
        format!("KAIROX_EVENTS_CASSANDRA={}", i.cassandra.join(",")),
        format!("KAIROX_EVENTS_KEYSPACE={}", i.keyspace),
        format!("KAIROX_EVENTS_BUFFER_MB={}", i.buffer_mb),
        "NO_COLOR=1".into(),
    ];
    for (k, v) in [("DATACENTER", &i.datacenter), ("CASSANDRA_USER", &i.username), ("CASSANDRA_PASSWORD", &i.password)]
    {
        if let Some(v) = v {
            env.push(format!("KAIROX_EVENTS_{k}={v}"));
        }
    }
    json!({
        "Image": format!("{image}:{}", i.version),
        "Env": env,
        "Labels": { LABEL: "events" },
        "HostConfig": {
            // Cassandra and KairoX listen on this server's own address.
            "NetworkMode": "host",
            "RestartPolicy": { "Name": "unless-stopped" },
            "Binds": [format!("{VOLUME}:/data")],
            "ReadonlyRootfs": true,
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
            "LogConfig": { "Type": "json-file", "Config": { "max-size": "20m", "max-file": "3" } },
        },
    })
}

impl Events {
    pub fn new(image: String) -> Arc<Events> {
        Arc::new(Events { image, job: Mutex::new(None) })
    }

    fn job(&self) -> std::sync::MutexGuard<'_, Option<Job>> {
        self.job.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub async fn status(&self, d: &Docker) -> Result<Status, String> {
        let mut s = Status { job: self.job().clone(), ..Default::default() };
        if let Some(c) = inspect(d, NAME).await? {
            s.installed = true;
            s.running = c["State"]["Running"] == true;
            let image = c["Config"]["Image"].as_str().unwrap_or_default();
            s.version = image.rsplit_once(':').map(|(_, t)| t.to_string()).unwrap_or_default();
            s.buffer_mb = c["Config"]["Env"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|e| e.as_str()?.strip_prefix("KAIROX_EVENTS_BUFFER_MB=")?.parse().ok());
        }
        Ok(s)
    }

    /// Start installing (or replacing) or removing in the background.
    pub fn start(self: &Arc<Self>, d: Arc<Docker>, install: Option<Install>) -> Result<String, String> {
        if let Some(i) = &install {
            check(i)?;
        }
        let kind = if install.is_some() { "install" } else { "remove" };
        {
            let mut job = self.job();
            if job.as_ref().is_some_and(|j| j.finished_ms.is_none()) {
                return Err("another change to the add-on is still running".into());
            }
            *job =
                Some(Job { kind: kind.into(), started_ms: now_ms(), finished_ms: None, ok: None, message: "".into() });
        }
        let me = self.clone();
        tokio::spawn(async move {
            let r = match &install {
                Some(i) => me.install(&d, i).await,
                None => remove(&d).await,
            };
            if let Err(e) = &r {
                tracing::error!("events add-on, {kind}: {e}");
            }
            if let Some(j) = me.job().as_mut() {
                j.finished_ms = Some(now_ms());
                j.ok = Some(r.is_ok());
                j.message = r.unwrap_or_else(|e| e);
            }
        });
        Ok(format!("started: {kind}"))
    }

    async fn install(&self, d: &Docker, i: &Install) -> Result<String, String> {
        let image = format!("{}:{}", self.image, i.version);
        let pulled = pull(d, &self.image, &i.version).await;
        let local = d.find(&format!("/images/{image}/json")).await?.is_some();
        if !local {
            let why = pulled.err().unwrap_or_else(|| "not found".into());
            return Err(format!(
                "could not download {image}: {why}. On a server without internet, load the add-on's image file with 'docker load' first"
            ));
        }
        // Left over from an install that was cut short.
        let had = inspect(d, NAME).await?.is_some();
        if had {
            delete(d, OLD).await?;
            stop(d, NAME).await?;
            d.api(Method::POST, &format!("/containers/{NAME}/rename?name={OLD}"), None, QUICK).await?;
        }
        let new = self.run(d, i).await;
        if let Err(e) = new {
            delete(d, NAME).await?;
            if had || inspect(d, OLD).await?.is_some() {
                d.api(Method::POST, &format!("/containers/{OLD}/rename?name={NAME}"), None, QUICK).await?;
                d.api(Method::POST, &format!("/containers/{NAME}/start"), None, QUICK).await?;
                return Err(format!("{e}. The version before runs again"));
            }
            return Err(e);
        }
        delete(d, OLD).await?;
        Ok(format!("KairoX Events {} is installed", i.version))
    }

    /// Create and start the container, and see that it stays up.
    async fn run(&self, d: &Docker, i: &Install) -> Result<(), String> {
        let spec = container(&self.image, i);
        d.api(Method::POST, &format!("/containers/create?name={NAME}"), Some(spec), QUICK).await?;
        d.api(Method::POST, &format!("/containers/{NAME}/start"), None, QUICK).await?;
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let c = inspect(d, NAME).await?.ok_or("the add-on's container is gone")?;
            if c["RestartCount"].as_i64().unwrap_or(0) > 0 || c["State"]["Running"] != true {
                return Err("the add-on stops right after its start; see 'docker logs kairox-events'".into());
            }
            if c["State"]["Health"]["Status"] == "healthy" {
                return Ok(());
            }
        }
        Err("the add-on did not become ready within a minute".into())
    }
}

/// The container by name, if there is one that this helper made.
async fn inspect(d: &Docker, name: &str) -> Result<Option<Value>, String> {
    let c = d.find(&format!("/containers/{name}/json")).await?;
    match c {
        Some(c) if c["Config"]["Labels"][LABEL] != "events" => {
            Err(format!("a container named {name} exists that KairoX did not make; rename or remove it first"))
        }
        c => Ok(c),
    }
}

async fn stop(d: &Docker, name: &str) -> Result<(), String> {
    d.api(Method::POST, &format!("/containers/{name}/stop?t=30"), None, Duration::from_secs(60)).await.map(drop)
}

async fn delete(d: &Docker, name: &str) -> Result<(), String> {
    if inspect(d, name).await?.is_none() {
        return Ok(());
    }
    d.api(Method::DELETE, &format!("/containers/{name}?force=true"), None, QUICK).await.map(drop)
}

/// The container goes; events in Cassandra and the disk buffer stay.
async fn remove(d: &Docker) -> Result<String, String> {
    if inspect(d, NAME).await?.is_some() {
        stop(d, NAME).await?;
    }
    delete(d, NAME).await?;
    delete(d, OLD).await?;
    Ok("KairoX Events is removed. The saved events are still in Cassandra".into())
}

async fn pull(d: &Docker, image: &str, tag: &str) -> Result<(), String> {
    let path = format!("/images/create?fromImage={}&tag={}", encode(image), encode(tag));
    let out = d.text(Method::POST, &path, PULL).await?;
    // Docker answers 200 first and reports a failure in the progress lines.
    let error = |l: &str| serde_json::from_str::<Value>(l).ok()?["error"].as_str().map(str::to_string);
    match out.lines().find_map(error) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install() -> Install {
        Install {
            version: "0.1.0".into(),
            token: "x".repeat(48),
            cassandra: vec!["127.0.0.1:9042".into()],
            keyspace: "kairox".into(),
            datacenter: None,
            username: Some("u".into()),
            password: None,
            buffer_mb: 2048,
        }
    }

    #[test]
    fn only_a_version_can_be_chosen() {
        assert!(check(&install()).is_ok());
        for v in ["", "a/b", "x:y", "1@sha256", "-1", "1 2", "../x"] {
            assert!(check(&Install { version: v.into(), ..install() }).is_err(), "{v}");
        }
        assert!(check(&Install { token: "short".into(), ..install() }).is_err());
        let c = container(IMAGE, &install());
        assert_eq!(c["Image"], "ghcr.io/kairox-db/kairox-events:0.1.0");
        assert_eq!(c["HostConfig"]["Binds"], json!(["kairox-events:/data"]), "no folder of the server");
        assert!(c["HostConfig"].get("Privileged").is_none());
        let env = c["Env"].to_string();
        assert!(env.contains("CASSANDRA_USER=u") && !env.contains("CASSANDRA_PASSWORD"));
    }
}
