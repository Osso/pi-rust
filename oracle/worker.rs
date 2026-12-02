use std::io::{self, BufReader, BufWriter};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::{self, JoinHandle};

use rustix::process::{Pid, Signal, kill_process_group};

pub(crate) struct OracleWorker {
    child: Child,
    pub(crate) stdin: BufWriter<ChildStdin>,
    pub(crate) stdout: BufReader<ChildStdout>,
    stderr_relay: Option<JoinHandle<io::Result<u64>>>,
}

impl OracleWorker {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = BufWriter::new(child.stdin.take().expect("piped oracle stdin"));
        let stdout = BufReader::new(child.stdout.take().expect("piped oracle stdout"));
        let mut stderr = child.stderr.take().expect("piped oracle stderr");
        let stderr_relay = thread::spawn(move || io::copy(&mut stderr, &mut io::stderr()));
        Ok(Self {
            child,
            stdin,
            stdout,
            stderr_relay: Some(stderr_relay),
        })
    }
}

impl Drop for OracleWorker {
    fn drop(&mut self) {
        let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        let _ = self.child.wait();
        // Waiting for tsx alone does not close stderr in its Node worker.
        self.stderr_relay
            .take()
            .expect("oracle stderr relay exists")
            .join()
            .expect("oracle stderr relay must not panic")
            .expect("oracle stderr must forward to the test");
    }
}
