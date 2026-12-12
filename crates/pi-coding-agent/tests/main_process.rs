//! Process differentials for the `pi` binary against the pinned `cli.ts`.
//!
//! Startup paths that do not depend on unported bundled extensions or network
//! providers are compared byte-for-byte. `--help`, `tools`, and `extensions`
//! are covered by behavioral assertions because their output includes port-
//! specific extension support and approved gaps.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

#[path = "main_process/support_1.rs"]
mod support_1;

#[path = "main_process/support_2.rs"]
mod support_2;

#[path = "main_process/part_1.rs"]
mod part_1;

#[path = "main_process/part_2.rs"]
mod part_2;

#[path = "main_process/part_3.rs"]
mod part_3;

#[path = "main_process/part_4.rs"]
mod part_4;

#[path = "main_process/template_collisions.rs"]
mod template_collisions;

#[path = "support/release_gate.rs"]
mod release_gate;
use release_gate::wait_for_release;

#[path = "main_process/restart_batches.rs"]
mod restart_batches;

#[cfg(unix)]
#[path = "main_process/child_pyrun_recovery.rs"]
mod child_pyrun_recovery;

#[cfg(unix)]
#[path = "main_process/child_assignment_recovery.rs"]
mod child_assignment_recovery;

use support_1::*;
use support_2::*;
