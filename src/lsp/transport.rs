use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

pub struct Transport {
    child: Child,
    output: Sender<Value>,
    pub input: Receiver<Result<Value, String>>,
}

impl Transport {
    pub fn spawn(
        executable: &Path,
        args: &[String],
        environment: &BTreeMap<String, String>,
        root: &Path,
    ) -> io::Result<Self> {
        let mut child = Command::new(executable)
            .args(args)
            .envs(environment)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            // Reap the child so a failed start does not leave it running or as a zombie.
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(
                "the server's stdin or stdout was not piped",
            ));
        };
        let (read, input) = mpsc::channel();
        let (output, written) = mpsc::channel::<Value>();
        let write_errors = read.clone();
        thread::spawn(move || {
            let mut stdin = stdin;
            for message in written {
                if let Err(error) = write_message(&mut stdin, &message) {
                    let _ = write_errors.send(Err(error.to_string()));
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            loop {
                let message = read_message(&mut stdout).map_err(|error| error.to_string());
                let done = message.is_err();
                if read.send(message).is_err() || done {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            output,
            input,
        })
    }

    pub fn send(&self, message: Value) -> bool {
        self.output.send(message).is_ok()
    }

    pub fn wait_for_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(100);
        while Instant::now() < deadline {
            if self.child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn write_message(out: &mut impl Write, message: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    write!(out, "Content-Length: {}\r\n\r\n", bytes.len())?;
    out.write_all(&bytes)?;
    out.flush()
}

fn read_message(input: &mut impl BufRead) -> io::Result<Value> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "language server closed its output",
            ));
        }
        let header = header.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        if let Some((key, value)) = header.split_once(':')
            && key.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length
        .filter(|&length| length <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid LSP Content-Length"))?;
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_consecutive_frames_using_utf8_byte_lengths() {
        let first = json!({ "jsonrpc": "2.0", "id": 1, "result": "한😀" });
        let second = json!({ "jsonrpc": "2.0", "method": "exit" });
        let mut frames = Vec::new();
        write_message(&mut frames, &first).unwrap();
        write_message(&mut frames, &second).unwrap();
        let mut input = frames.as_slice();
        assert_eq!(read_message(&mut input).unwrap(), first);
        assert_eq!(read_message(&mut input).unwrap(), second);
        assert!(input.is_empty());
    }
}
