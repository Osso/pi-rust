#!/usr/bin/python3
"""Run the former file targets within their current integration-test binaries."""

import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
RUNNER = ROOT / "scripts/cargo-runner.sh"

# Each target lists its selected fixture modules. An empty string denotes a
# standalone target: keep its process boundary and run its own libtest directly.
SELECTIONS = {
    "focused": {
        "pi-coding-agent": {
            "config_value_status": "",
            "suite_core_1": "config_value_references defaults agent_core_fuzzy_match_result",
            "suite_core_5": "source_info thinking_level_validator skill_block",
            "suite_modes": "rpc_jsonl cli_mode",
            "suite_session_1": "session_tool_output_constants current_session_version",
            "suite_tool_data": (
                "format_size truncation_constants agent_core_edit_line_endings "
                "agent_core_edit_record agent_core_applied_edits_result agent_core_edit_diff_full"
            ),
        },
        "pi-agent-core": {
            "suite_core": (
                "sanitize_binary_output harness_errors thinking_level resources prompt_templates "
                "skill_formatting summary_markers branch_summary_message prompt_template_diagnostic "
                "summarization_system_prompt cut_point_result harness_env shell_output_capture "
                "messages_convert branch_summarization"
            ),
            "suite_modes": "queue_mode",
            "suite_session": (
                "compaction_errors agent_tool_execution_context compaction_settings context_usage_estimate "
                "compaction_details compaction_utils compaction"
            ),
            "suite_tools": (
                "truncate file_info tool_execution_mode before_tool_call_result file_operations "
                "bash_execution_message"
            ),
        },
    },
    "differential": {
        "pi-coding-agent": {
            "differential_config_value_references": "",
            "suite_core_2": (
                "differential_skill_block differential_default_thinking_level "
                "differential_thinking_level_validator differential_source_info"
            ),
            "suite_modes": "differential_rpc_jsonl differential_cli_mode",
            "suite_session_1": "differential_current_session_version",
            "suite_tool_data": "differential_format_size differential_truncation_constants",
            "suite_tools": "differential_tool_output_persistence_constants",
        },
        "pi-agent-core": {
            "suite_session": "differential_compaction",
            "suite_tools": "differential_truncate",
        },
    },
}

VALUE_OPTIONS = {"--color", "--format", "--logfile", "--shuffle-seed", "--test-threads"}


def list_names(command):
    listing = subprocess.check_output(
        [*command, "--list", "--format=terse", "--color=never"], text=True
    )
    return [
        line.rsplit(": ", 1)[0]
        for line in listing.splitlines()
        if line.endswith((": test", ": benchmark"))
    ]


def split_filters(arguments):
    """Take out only libtest's name filters and keep its other options."""
    options, includes, excludes = [], [], []
    exact = False
    args = iter(arguments)
    for arg in args:
        if arg == "--":
            includes.extend(args)
            break
        if arg == "--exact":
            exact = True
            continue
        if not arg.startswith("-") or arg == "-":
            includes.append(arg)
            continue
        flag, assigned, value = arg.partition("=")
        short_value = flag.endswith("Z") and not flag[1:-1].strip("hq")
        separate_value = not assigned and (flag == "--skip" or flag in VALUE_OPTIONS or short_value)
        if separate_value:
            value = next(args, None)
            if value is None:
                raise ValueError(f"missing value for {flag}")
        if flag == "--skip":
            excludes.append(value)
            continue
        options.append(arg)
        if separate_value:
            options.append(value)
    return options, includes, excludes, exact


def matches_filter(name, pattern, exact):
    module, _, original = name.partition("::")
    if exact:
        return pattern in (name, original)
    # Keep substring filters relative to the old file, unless the caller
    # explicitly uses its new module prefix from the listing.
    return pattern in original or (pattern.startswith(module + "::") and name.startswith(pattern))


def select_args(names, modules, arguments):
    options, includes, excludes, exact = split_filters(arguments)
    found = {name.partition("::")[0] for name in names}
    if missing := modules - found:
        raise ValueError(f"no tests discovered in modules: {', '.join(sorted(missing))}")
    selected = [
        name for name in names
        if name.partition("::")[0] in modules
        and (not includes or any(matches_filter(name, f, exact) for f in includes))
        and not any(matches_filter(name, f, exact) for f in excludes)
    ]
    # No positional filters means "run everything". `::` is not a test name.
    return [*options, "--exact", "--", *(selected or ["::"])]


def run_target(mode, package, binary, arguments):
    target = Path(binary).name.rsplit("-", 1)[0]
    targets = SELECTIONS[mode][package]
    if target not in targets:
        raise ValueError(f"{package}/{target} is not part of the {mode} selection")
    command = [str(RUNNER), binary]
    if modules := set(targets[target].split()):
        arguments = select_args(list_names(command), modules, arguments)
    os.execv(command[0], [*command, *arguments])


def run_mode(mode, arguments):
    for package, targets in SELECTIONS[mode].items():
        runner = f'target."cfg(all())".runner = "scripts/select_tests.py --runner {mode} {package}"'
        command = ["cargo", "test", "-p", package, "--config", runner]
        for target in targets:
            command.extend(("--test", target))
        result = subprocess.run([*command, *arguments], cwd=ROOT)
        if result.returncode:
            return result.returncode
    return 0


if __name__ == "__main__":
    try:
        if sys.argv[1] == "--runner":
            run_target(*sys.argv[2:5], sys.argv[5:])
        else:
            sys.exit(run_mode(sys.argv[1], sys.argv[2:]))
    except (OSError, ValueError) as error:
        sys.exit(f"test selection: {error}")
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
