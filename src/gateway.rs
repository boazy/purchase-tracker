//! Client for `omp auth-gateway stdio`: chat and judge models over JSON lines,
//! using the credentials and model roles of the installed omp.

use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{collections::HashMap, io::Write};

use eyre::{Result, WrapErr, bail, eyre};
use serde_json::{Value, json};

use crate::rpc::{Frame, preview, spawn_frame_reader, spawn_stderr_tail, wait_bounded};

const STARTUP: Duration = Duration::from_secs(60);
/// One `call`, however many requests it holds.
const CALL: Duration = Duration::from_secs(300);
const SHUTDOWN: Duration = Duration::from_secs(3);

pub struct Reply {
    pub status: u64,
    pub body: Value,
}

impl Reply {
    /// The body of a successful reply, or the reason it failed.
    pub fn into_body(self) -> Result<Value> {
        if self.status == 200 {
            return Ok(self.body);
        }
        let reason = self.body["error"]["message"]
            .as_str()
            .map_or_else(|| self.body.to_string(), str::to_owned);
        bail!("omp answered {}: {}", self.status, preview(&reason))
    }
}

pub struct Gateway {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Receiver<Frame>,
    stderr: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
    _dir: tempfile::TempDir,
}

impl Gateway {
    pub fn start() -> Result<Self> {
        let mut command = Command::new("omp");
        command.args(["auth-gateway", "stdio"]);
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Result<Self> {
        let dir = tempfile::tempdir().wrap_err("creating gateway directory")?;
        let mut child = command
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .wrap_err("starting `omp auth-gateway stdio`")?;
        let stderr = Arc::new(Mutex::new(Vec::new()));
        spawn_stderr_tail(
            child.stderr.take().expect("stderr is piped"),
            Arc::clone(&stderr),
        );
        let mut gateway = Self {
            stdin: child.stdin.take(),
            frames: spawn_frame_reader(child.stdout.take().expect("stdout is piped")),
            child,
            stderr,
            next_id: 0,
            _dir: dir,
        };
        let ready = gateway
            .frame(Instant::now() + STARTUP)
            .wrap_err("`omp auth-gateway stdio` did not start; `omp update` may help")?;
        if ready["ready"] != true {
            bail!(
                "unexpected first line from omp: {}",
                preview(&ready.to_string())
            );
        }
        Ok(gateway)
    }

    /// Sends all `bodies` at once and returns their replies in the same order.
    pub fn call(&mut self, path: &str, bodies: Vec<Value>) -> Result<Vec<Reply>> {
        let deadline = Instant::now() + CALL;
        let first = self.next_id;
        let count = bodies.len();
        self.next_id += count as u64;
        for (id, body) in (first..).zip(bodies) {
            let mut line = serde_json::to_vec(&json!({"id":id,"path":path,"body":body}))?;
            line.push(b'\n');
            let stdin = self.stdin.as_mut().expect("stdin is open until drop");
            if let Err(error) = stdin.write_all(&line) {
                return Err(eyre!(error).wrap_err(format!(
                    "writing to the omp gateway{}",
                    self.stderr_suffix()
                )));
            }
        }
        let mut replies = HashMap::new();
        while replies.len() < count {
            let mut frame = self.frame(deadline)?;
            // Late replies to a call that timed out have earlier IDs.
            let Some(id) = frame["id"].as_u64().filter(|id| *id >= first) else {
                continue;
            };
            replies.insert(
                id,
                Reply {
                    status: frame["status"].as_u64().unwrap_or(0),
                    body: frame["body"].take(),
                },
            );
        }
        (first..self.next_id)
            .map(|id| {
                replies
                    .remove(&id)
                    .ok_or_else(|| eyre!("omp answered a request that was not sent"))
            })
            .collect()
    }

    fn frame(&mut self, deadline: Instant) -> Result<Value> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.frames.recv_timeout(left) {
            Ok(Frame::Line(line)) => serde_json::from_slice(&line).wrap_err_with(|| {
                format!(
                    "omp gateway wrote a line that is not JSON: {}",
                    preview(&String::from_utf8_lossy(&line))
                )
            }),
            Ok(Frame::Error(error)) => bail!("reading from the omp gateway: {error}"),
            Err(RecvTimeoutError::Timeout) => {
                bail!("timed out waiting for omp{}", self.stderr_suffix())
            }
            Err(RecvTimeoutError::Disconnected) => {
                // Lets the last of stderr arrive.
                wait_bounded(&mut self.child, Duration::from_secs(1));
                bail!("the omp gateway stopped{}", self.stderr_suffix())
            }
        }
    }

    fn stderr_suffix(&self) -> String {
        let tail = self.stderr.lock().expect("stderr reader does not panic");
        match String::from_utf8_lossy(&tail).trim() {
            "" => String::new(),
            text => format!("; stderr: {text}"),
        }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if wait_bounded(&mut self.child, SHUTDOWN).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn script(text: &str) -> Result<Gateway> {
        let mut command = Command::new("sh");
        command.args(["-c", text]);
        Gateway::spawn(command)
    }

    #[test]
    fn replies_are_matched_to_requests_and_a_stopped_gateway_says_why() {
        let mut gateway = script(
            r#"echo '{"ready":true}'; read a; read b
            echo '{"id":1,"status":404,"body":{"error":{"message":"no such model"}}}'
            echo '{"id":0,"status":200,"body":"first"}'
            read c; echo 'signed out' >&2"#,
        )
        .unwrap();
        let mut replies = gateway.call("/x", vec![json!(1), json!(2)]).unwrap();
        let error = replies.pop().unwrap().into_body().unwrap_err().to_string();
        assert!(error.contains("404: no such model"), "{error}");
        assert_eq!(replies.pop().unwrap().into_body().unwrap(), "first");
        let error = gateway
            .call("/x", vec![json!(3)])
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("signed out"), "{error}");
        assert!(script("echo 'Unknown action' >&2").is_err());
    }
}
