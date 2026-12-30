//! The Docker backend: Cassandra is the `cassandra` service of the KairoX
//! docker compose project. Only Docker's own API is used (no docker CLI),
//! and only for that one container: find it, stop, start, restart, and run
//! `nodetool` in it. [`crate::events`] uses it for the events add-on.

use crate::unix_http::call;
use hyper::{Method, StatusCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

pub struct Docker {
    pub socket: PathBuf,
    /// docker compose project name (`kairox` for the zip install).
    pub project: String,
    pub service: String,
}

impl Docker {
    pub(crate) async fn api(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let body = body.map(|b| b.to_string().into_bytes());
        let (status, bytes) = call(&self.socket, method, path, &[], body, timeout).await?;
        if !status.is_success() && status != StatusCode::NOT_MODIFIED {
            let msg = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
            return Err(format!("docker: {status}: {msg}"));
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// `GET`, with `None` for something that does not exist.
    pub(crate) async fn find(&self, path: &str) -> Result<Option<Value>, String> {
        let (status, bytes) = call(&self.socket, Method::GET, path, &[], None, Duration::from_secs(10)).await?;
        match status {
            StatusCode::NOT_FOUND => Ok(None),
            s if s.is_success() => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("docker: {e}")),
            s => Err(format!("docker: {s}: {}", String::from_utf8_lossy(&bytes).trim())),
        }
    }

    /// A request whose answer is not one JSON value.
    pub(crate) async fn text(&self, method: Method, path: &str, timeout: Duration) -> Result<String, String> {
        let (status, bytes) = call(&self.socket, method, path, &[], None, timeout).await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if status.is_success() { Ok(text) } else { Err(format!("docker: {status}: {}", text.trim())) }
    }

    /// The Cassandra container: its id and whether it runs.
    pub async fn container(&self) -> Result<(String, bool), String> {
        let filters = json!({"label": [
            format!("com.docker.compose.project={}", self.project),
            format!("com.docker.compose.service={}", self.service),
        ]})
        .to_string();
        let path = format!("/containers/json?all=true&filters={}", encode(&filters));
        let list = self.api(Method::GET, &path, None, Duration::from_secs(10)).await?;
        let c = list
            .as_array()
            .and_then(|a| a.first())
            .ok_or_else(|| format!("no container for service {} of project {}", self.service, self.project))?;
        let id = c["Id"].as_str().unwrap_or_default().to_string();
        Ok((id, c["State"].as_str() == Some("running")))
    }

    pub async fn restart(&self) -> Result<(), String> {
        let (id, _) = self.container().await?;
        self.api(Method::POST, &format!("/containers/{id}/restart?t=120"), None, Duration::from_secs(180)).await?;
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), String> {
        let (id, _) = self.container().await?;
        self.api(Method::POST, &format!("/containers/{id}/stop?t=120"), None, Duration::from_secs(180)).await?;
        Ok(())
    }

    pub async fn start(&self) -> Result<(), String> {
        let (id, _) = self.container().await?;
        self.api(Method::POST, &format!("/containers/{id}/start"), None, Duration::from_secs(60)).await?;
        Ok(())
    }

    /// Run a command in the container; its output, or an error with it.
    pub async fn exec(&self, cmd: &[&str], timeout: Duration) -> Result<String, String> {
        let (id, running) = self.container().await?;
        if !running {
            return Err("Cassandra is not running".into());
        }
        let created = self
            .api(
                Method::POST,
                &format!("/containers/{id}/exec"),
                Some(json!({"AttachStdout": true, "AttachStderr": true, "Tty": true, "Cmd": cmd})),
                Duration::from_secs(10),
            )
            .await?;
        let exec = created["Id"].as_str().ok_or("docker: no exec id")?.to_string();
        // With a TTY the output comes back as plain text, not multiplexed.
        let body = json!({"Detach": false, "Tty": true}).to_string().into_bytes();
        let (status, out) =
            call(&self.socket, Method::POST, &format!("/exec/{exec}/start"), &[], Some(body), timeout).await?;
        if !status.is_success() {
            return Err(format!("docker exec: {status}"));
        }
        let out = String::from_utf8_lossy(&out).replace("\r\n", "\n");
        let info = self.api(Method::GET, &format!("/exec/{exec}/json"), None, Duration::from_secs(10)).await?;
        match info["ExitCode"].as_i64() {
            Some(0) => Ok(out),
            code => Err(format!("{} exited with {code:?}: {}", cmd.join(" "), out.trim())),
        }
    }
}

/// Percent-encode a query value.
pub(crate) fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes() {
        assert_eq!(super::encode("{\"a\":[1]}"), "%7B%22a%22%3A%5B1%5D%7D");
    }
}
