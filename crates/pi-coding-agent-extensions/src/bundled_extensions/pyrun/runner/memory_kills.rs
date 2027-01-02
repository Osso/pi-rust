//! Tells a kill by the memory limit of a managed project from other SIGKILLs.

/// The project launcher mounts the cgroup that holds the limit here.
const PROJECT_MEMORY_EVENTS: &str = "/run/pi-project/cgroup/memory.events";

pub(super) const MEMORY_LIMIT_NOTE: &str = ": the kernel ended processes during this call because the project reached its memory limit. Use less memory or fewer parallel jobs; /run/pi-project/cgroup has the limits";

/// Processes that the kernel has ended for memory in this project. `None` outside a project.
pub(super) fn read_project_memory_kills() -> Option<u64> {
    parse_memory_kills(&std::fs::read_to_string(PROJECT_MEMORY_EVENTS).ok()?)
}

fn parse_memory_kills(events: &str) -> Option<u64> {
    events
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_kill_count_and_not_the_group_kill_count() {
        let events = "low 0\nhigh 7480176\nmax 2445641\noom 371\noom_group_kill 3\noom_kill 16\n";
        assert_eq!(parse_memory_kills(events), Some(16));
        assert_eq!(parse_memory_kills("low 0\n"), None);
    }
}
