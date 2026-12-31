//! Client for `omp auth-gateway stdio`: chat and judge models over JSON lines,
//! using the credentials and model roles of the installed omp.

use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{collections::HashMap, io::Write};

use eyre::{Result, WrapErr, bail, eyre};
use serde_json::{Value, json};

use crate::rpc::{
    Frame, Unavailable, preview, spawn_frame_reader, spawn_stderr_tail, wait_bounded,
};

const STARTUP: Duration = Duration::from_secs(60);
/// One `call`, however many requests it holds.
const CALL: Duration = Duration::from_secs(300);
const SHUTDOWN: Duration = Duration::from_secs(3);

pub struct Reply {
    pub status: u64,
    pub body: Value,
}

impl Reply {
    /// The body of a successful reply, or the reason it failed. That is [`Unavailable`]
    /// unless the status can be due to what this request contained.
    pub fn into_body(self) -> Result<Value> {
        if self.status == 200 {
            return Ok(self.body);
        }
        let reason = self.body["error"]["message"]
            .as_str()
            .map_or_else(|| self.body.to_string(), str::to_owned);
        let reason = format!("omp answered {}: {}", self.status, preview(&reason));
        match self.status {
            400 | 413 | 422 => bail!(reason),
            _ => bail!(Unavailable(reason)),
        }
    }
}

/// Where to send each reply, by request ID; or why no more replies will come.
type Waiting = Result<HashMap<u64, Sender<(u64, Reply)>>, String>;

/// Threads may share one gateway: `call` does not hold up calls from other threads.
pub struct Gateway {
    child: Mutex<Child>,
    stdin: Mutex<(u64, Option<ChildStdin>)>,
    waiting: Arc<Mutex<Waiting>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    _dir: tempfile::TempDir,
}

const POISONED: &str = "no thread panics while holding a gateway lock";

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
        let frames = spawn_frame_reader(child.stdout.take().expect("stdout is piped"));
        let gateway = Self {
            stdin: Mutex::new((0, child.stdin.take())),
            child: Mutex::new(child),
            waiting: Arc::new(Mutex::new(Ok(HashMap::new()))),
            stderr,
            _dir: dir,
        };
        let ready = match frames.recv_timeout(STARTUP) {
            Ok(frame) => parse(frame).map_err(|reason| eyre!(reason)),
            Err(RecvTimeoutError::Timeout) => Err(eyre!(
                "timed out waiting for omp{}",
                gateway.stderr_suffix()
            )),
            Err(RecvTimeoutError::Disconnected) => Err(gateway.stopped(STOPPED)),
        }
        .wrap_err("`omp auth-gateway stdio` did not start; `omp update` may help")?;
        if ready["ready"] != true {
            bail!(
                "unexpected first line from omp: {}",
                preview(&ready.to_string())
            );
        }
        let waiting = Arc::clone(&gateway.waiting);
        std::thread::spawn(move || deliver(&frames, &waiting));
        Ok(gateway)
    }

    /// Sends all `bodies` at once and returns their replies in the same order.
    pub fn call(&self, path: &str, bodies: Vec<Value>) -> Result<Vec<Reply>> {
        let deadline = Instant::now() + CALL;
        let count = bodies.len();
        let (sender, receiver) = channel();
        let first = {
            let mut stdin = self.stdin.lock().expect(POISONED);
            let first = stdin.0;
            stdin.0 += count as u64;
            match &mut *self.waiting.lock().expect(POISONED) {
                Ok(waiting) => {
                    waiting.extend((first..stdin.0).map(|id| (id, sender.clone())));
                }
                Err(reason) => return Err(self.stopped(reason)),
            }
            let pipe = stdin.1.as_mut().expect("stdin is open until drop");
            for (id, body) in (first..).zip(bodies) {
                let mut line = serde_json::to_vec(&json!({"id":id,"path":path,"body":body}))?;
                line.push(b'\n');
                if let Err(error) = pipe.write_all(&line) {
                    return Err(self.stopped(&format!("writing to the omp gateway: {error}")));
                }
            }
            first
        };
        // Only the reader's copies are left, so the channel closes if the gateway stops.
        drop(sender);
        let mut replies: Vec<Option<Reply>> = (0..count).map(|_| None).collect();
        for _ in 0..count {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(left) {
                Ok((id, reply)) => replies[(id - first) as usize] = Some(reply),
                Err(RecvTimeoutError::Timeout) => {
                    bail!("timed out waiting for omp{}", self.stderr_suffix())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let waiting = self.waiting.lock().expect(POISONED);
                    let reason = waiting.as_ref().err().map_or(STOPPED, String::as_str);
                    return Err(self.stopped(reason));
                }
            }
        }
        // Each ID is delivered once, so `count` deliveries fill every place.
        Ok(replies.into_iter().flatten().collect())
    }

    fn stopped(&self, reason: &str) -> eyre::Report {
        // Lets the last of stderr arrive.
        wait_bounded(
            &mut self.child.lock().expect(POISONED),
            Duration::from_secs(1),
        );
        eyre!("{reason}{}", self.stderr_suffix())
    }

    fn stderr_suffix(&self) -> String {
        let tail = self.stderr.lock().expect("stderr reader does not panic");
        match String::from_utf8_lossy(&tail).trim() {
            "" => String::new(),
            text => format!("; stderr: {text}"),
        }
    }
}

const STOPPED: &str = "the omp gateway stopped";

fn parse(frame: Frame) -> Result<Value, String> {
    match frame {
        Frame::Line(line) => serde_json::from_slice(&line).map_err(|error| {
            format!(
                "omp gateway wrote a line that is not JSON ({error}): {}",
                preview(&String::from_utf8_lossy(&line))
            )
        }),
        Frame::Error(error) => Err(format!("reading from the omp gateway: {error}")),
    }
}

/// Hands each reply to the call waiting for it, until the gateway stops.
fn deliver(frames: &Receiver<Frame>, waiting: &Mutex<Waiting>) {
    let reason = loop {
        let Ok(frame) = frames.recv() else {
            break STOPPED.to_owned();
        };
        let mut frame = match parse(frame) {
            Ok(frame) => frame,
            Err(reason) => break reason,
        };
        let sender = match (frame["id"].as_u64(), &mut *waiting.lock().expect(POISONED)) {
            (Some(id), Ok(waiting)) => waiting.remove(&id).map(|sender| (id, sender)),
            _ => None,
        };
        if let Some((id, sender)) = sender {
            let reply = Reply {
                status: frame["status"].as_u64().unwrap_or(0),
                body: frame["body"].take(),
            };
            // Fails if the call has timed out.
            let _ = sender.send((id, reply));
        }
    };
    *waiting.lock().expect(POISONED) = Err(reason);
}

impl Drop for Gateway {
    fn drop(&mut self) {
        // Never panic here: a poisoned lock still holds the process to stop.
        let stdin = self.stdin.get_mut().unwrap_or_else(|e| e.into_inner());
        drop(stdin.1.take());
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        if wait_bounded(child, SHUTDOWN).is_none() {
            let _ = child.kill();
            let _ = child.wait();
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
        let gateway = script(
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

    #[test]
    fn a_slow_call_does_not_hold_up_another() {
        // Answers the first request only after the second one's reply was used.
        let gateway = script(
            r#"echo '{"ready":true}'; read a; read b
            echo '{"id":1,"status":200,"body":"fast"}'; read c
            echo '{"id":0,"status":200,"body":"slow"}'; echo '{"id":2,"status":200,"body":"last"}'; read d"#,
        )
        .unwrap();
        let ask = |n| {
            let reply = gateway.call("/x", vec![json!(n)]).unwrap().remove(0);
            reply.into_body().unwrap()
        };
        std::thread::scope(|scope| {
            let slow = scope.spawn(|| ask(0));
            while gateway.stdin.lock().unwrap().0 == 0 {
                std::thread::yield_now();
            }
            assert_eq!(ask(1), "fast");
            assert_eq!(ask(2), "last");
            assert_eq!(slow.join().unwrap(), "slow");
        });
    }
}
