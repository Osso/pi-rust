//! Process-level tests for the `pi` binary.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::Value;

#[path = "support/package_themes.rs"]
mod package_themes;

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
#[path = "main_process/secret_formats.rs"]
mod secret_formats;

#[cfg(unix)]
#[path = "main_process/child_pyrun_recovery.rs"]
mod child_pyrun_recovery;

#[cfg(unix)]
#[path = "main_process/child_assignment_recovery.rs"]
mod child_assignment_recovery;

use support_1::*;
use support_2::*;
