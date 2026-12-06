//! Machine CPU and memory load frames mapped from `coding-agent/src/cli/server-load.ts`.

use std::time::Duration;

use pi_coding_agent_base::server_wire::frame_object;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_os::CpuTimes;

/// Sample interval shared by hub machine events and spoke link reports.
pub const LOAD_INTERVAL: Duration = Duration::from_secs(5);

/// CPU busy and memory used, each as a whole percentage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MachineLoad {
    pub cpu: f64,
    pub memory: f64,
}

/// Tracks the previous CPU totals used to compute busy time since the last sample.
pub struct MachineLoadSampler {
    previous: CpuTimes,
}

impl MachineLoadSampler {
    /// Creates a sampler before its first sample.
    pub fn new() -> Self {
        Self {
            previous: CpuTimes::default(),
        }
    }

    /// Samples host load; the first CPU percentage covers counters since boot.
    pub fn sample(&mut self) -> Result<Option<MachineLoad>, JsString> {
        let Some(current) = pi_js_compat::node_os::cpu_times().map_err(|error| JsString::from(error.to_string()))?
        else {
            return Ok(None);
        };
        let Some(memory) = pi_js_compat::node_os::memory_info().map_err(|error| JsString::from(error.to_string()))?
        else {
            return Ok(None);
        };
        if memory.total == 0 {
            return Err("MemTotal is zero".into());
        }
        let cpu_total = current.total - self.previous.total;
        let cpu_idle = current.idle - self.previous.idle;
        self.previous = current;
        let cpu = if cpu_total > 0.0 {
            (100.0 * (1.0 - cpu_idle / cpu_total)).round()
        } else {
            0.0
        };
        let memory = (100.0 * (1.0 - memory.available as f64 / memory.total as f64)).round();
        Ok(Some(MachineLoad { cpu, memory }))
    }
}

impl Default for MachineLoadSampler {
    fn default() -> Self {
        Self::new()
    }
}

/// Encodes a machine's load using the server protocol field names.
pub fn load_frame(load: MachineLoad) -> JsValue {
    frame_object([
        ("cpu", JsValue::Number(load.cpu)),
        ("memory", JsValue::Number(load.memory)),
    ])
}

/// Reads a valid spoke load object; malformed or out-of-range values return `None`.
pub fn parse_load(value: Option<&JsValue>) -> Option<MachineLoad> {
    let value = value?.as_object()?;
    let cpu = value.get("cpu")?.as_f64()?;
    let memory = value.get("memory")?.as_f64()?;
    if is_percent(cpu) && is_percent(memory) {
        Some(MachineLoad { cpu, memory })
    } else {
        None
    }
}

fn is_percent(value: f64) -> bool {
    value.is_finite() && (0.0..=100.0).contains(&value)
}
