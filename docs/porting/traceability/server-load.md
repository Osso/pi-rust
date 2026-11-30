# server-load.ts

Source: `packages/coding-agent/src/cli/server-load.ts` at pin `0da55c1d3`.

| Frozen behavior | Rust mapping | Proof / gap |
| --- | --- | --- |
| `MachineLoad` and `LOAD_INTERVAL_MS` | `cli::server_load::{MachineLoad, LOAD_INTERVAL}` | `server_load::linux_sampler_returns_whole_percentages` checks two samples and whole percentages in `[0, 100]`. |
| CPU sampling since boot and between samples | `cli::server_load::MachineLoadSampler`; `pi_js_compat::node_os::cpu_times` | Linux readers parse per-CPU `/proc/stat` user, nice, system, idle, and IRQ counters. `node_os::load_tests::proc_stat_sums_per_cpu_user_nice_system_idle_and_irq_counters` checks the counter mapping. |
| Memory in-use percentage | `pi_js_compat::node_os::memory_info`; `MachineLoadSampler::sample` | Linux reader uses `MemTotal` and `MemAvailable` from `/proc/meminfo`, matching the selected Node `os.totalmem()` / `os.freemem()` definitions. The focused sampler test checks a live Linux sample. |
| `parseLoad` validation | `cli::server_load::parse_load` | `server_load::load_parser_matches_the_pinned_typescript_module` compares missing, null, wrong-shape, valid, fractional, out-of-range, wrong-typed, and incomplete values with the current source oracle. |
| Hub sampling and `machine_updated` | `ServerHub::{sample_initial_load, sample_and_publish_load}` and daemon `load_timer` | Hub process test checks own load and the linked spoke's load; hub oracle tests check stored load, machine event data, and load removal while offline. |
| Spoke `link_load` reports | `server_spoke_link::start_load_reports`; daemon `dispatch_link_frame` | Real socket daemon test observes the first spoke machine event with valid load. `server_remote::server_allow_remote_execution_refusal_interoperates_in_both_directions` runs native/frozen hub-spoke directions, waits for load from each machine, and checks offline omission. |

**GAP:** non-Linux load sampling is not implemented. `node_os::{cpu_times, memory_info}` returns `None` there, and machine load remains absent. No dependency was added.
