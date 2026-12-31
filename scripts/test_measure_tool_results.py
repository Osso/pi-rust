import io
import json
import runpy
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().with_name('measure-tool-results.py')


def write_transcript(path, messages, day=29, *, timestamps=None):
    with path.open('w') as log:
        for sec, message in enumerate(messages):
            entry = {'type': 'message', 'id': f'{path.stem}-{sec}', 'message': message}
            timestamp = timestamps[sec] if timestamps is not None else f'2026-12-{day}T00:00:{sec:02}Z'
            if timestamp is not None:
                entry['timestamp'] = timestamp
            print(json.dumps(entry), file=log)


def run_report(*args, script=SCRIPT):
    output = io.StringIO()
    with (
        patch.object(sys, 'argv', [str(script), *args]),
        patch.object(sys, 'path', [str(script.parent), *sys.path]),
        redirect_stdout(output),
    ):
        runpy.run_path(str(script), run_name='__main__')
    return output.getvalue()


class ToolResultsTest(unittest.TestCase):
    def test_cli_counts_only_calls_with_start_and_result_in_window(self):
        calls = [
            ('grep', '2026-12-29T11:24:20.999Z', '2026-12-29T11:24:21Z'),
            ('read', '2026-12-29T11:24:21.000Z', '2026-12-29T06:24:22-05:00'),
            ('find', '2026-12-29T11:24:22.500Z', '2026-12-29T12:24:23.000+01:00'),
            ('ls', '2026-12-29T11:24:23Z', '2026-12-29T11:24:24Z'),
        ]
        messages, timestamps = [], []
        for tool, start, result in calls:
            messages.append({'role': 'assistant', 'content': [{'type': 'toolCall', 'id': tool}]})
            messages.append({
                'role': 'toolResult', 'toolCallId': tool, 'toolName': tool,
                'content': [{'type': 'text', 'text': 'result'}],
            })
            timestamps.extend([start, result])

        since, until = '2026-12-29T11:24:21Z', '2026-12-29T11:24:23Z'
        with tempfile.TemporaryDirectory() as root:
            write_transcript(Path(root, 'session.jsonl'), messages, timestamps=timestamps)
            for args, expected in [
                ([], ['grep', 'read', 'find', 'ls']),
                (['--since', since], ['read', 'find', 'ls']),
                (['--until', until], ['grep', 'read']),
                (['--since', since, '--until', until], ['read']),
                (['--since', '2026-12-29T06:24:21-05:00', '--until', until], ['read']),
            ]:
                with self.subTest(args=args):
                    rows = run_report(root, *args).split('\n\n', 1)[0].splitlines()[1:]
                    self.assertCountEqual([row.split()[:2] for row in rows], [[tool, '1'] for tool in expected])

    def test_newest_failure_is_not_the_last_directory_scanned(self):
        with tempfile.TemporaryDirectory() as root:
            roots = []
            for name, day in [('latest', 29), ('earlier', 28)]:
                folder = Path(root, name)
                folder.mkdir()
                roots.append(str(folder))
                messages = [
                    {'role': 'assistant', 'content': [{'type': 'toolCall', 'id': 'call'}]},
                    {
                        'role': 'toolResult',
                        'toolCallId': 'call',
                        'toolName': 'read',
                        'isError': True,
                        'content': [{'type': 'text', 'text': 'Not found'}],
                    },
                ]
                write_transcript(folder / f'{name}.jsonl', messages, day)
            output = run_report('--min', '2', *roots)
        self.assertIn('2    2 latest:latest-1 read: Not found', output)

    def test_pyrun_error_with_script_position_is_grouped_by_its_cause(self):
        text = (
            "Error: AttributeError: 'CommandResult' object has no attribute 'capture'; it has: exit_code, json\n"
            "  at script:1:7: print(cli.git('status').capture().run().capture())"
        )
        messages = [
            {'role': 'assistant', 'content': [{'type': 'toolCall', 'id': 'call'}]},
            {
                'role': 'toolResult',
                'toolCallId': 'call',
                'toolName': 'pyrun_eval',
                'isError': True,
                'content': [{'type': 'text', 'text': text}],
            },
        ]
        with tempfile.TemporaryDirectory() as root:
            write_transcript(Path(root, 'session.jsonl'), messages)
            output = run_report('--min', '1', root)
        self.assertIn('pyrun_eval: Error: AttributeError: # object has no attribute #; it has: exit_code, json', output)
        self.assertIn('CommandResult.capture', output)
        self.assertNotIn('at script', output)

    def test_missing_directory_is_an_error_not_an_empty_count(self):
        with tempfile.TemporaryDirectory() as root:
            with self.assertRaisesRegex(SystemExit, 'not a session directory: .*missing'):
                run_report(root, str(Path(root, 'missing')))

    def test_missing_pyrun_attributes_count_pairs_once_per_failed_result(self):
        command = "AttributeError: 'CommandResult' object has no attribute 'run'"
        other = "AttributeError: 'OtherType' object has no attribute 'run'"
        results = [
            ('pyrun_eval', True, '\n'.join([
                'Traceback (most recent call last):', command, command, other,
                "AttributeError: 'OtherType' object has no attribute '_once2'",
                f'logged: {command}', f'{other} from a log',
                "AttributeError: 'invalid.type' object has no attribute 'run'",
                "AttributeError: 'OtherType' object has no attribute 'invalid.attr'",
                "AttributeError: invalid text has no attribute 'run'",
            ])),
            ('pyrun_eval', True, f'Error: {command}\n{other}'),
            ('pyrun_eval', False, command),
            ('read', True, other),
        ]
        messages = [{'role': 'assistant', 'content': [
            {'type': 'toolCall', 'id': f'call-{index}'} for index in range(len(results))
        ]}]
        messages.extend(
            {
                'role': 'toolResult',
                'toolCallId': f'call-{index}',
                'toolName': tool,
                'isError': failed,
                'content': [{'type': 'text', 'text': text}],
            }
            for index, (tool, failed, text) in enumerate(results)
        )
        with tempfile.TemporaryDirectory() as root:
            write_transcript(Path(root, 'session.jsonl'), messages)
            all_pairs = run_report('--min', '1', root)
            repeated_pairs = run_report('--min', '2', root)

        header = '\n\ncount, missing attribute (class.attribute)\n'
        expected = ['2 CommandResult.run', '2 OtherType.run']
        self.assertCountEqual(
            [line.strip() for line in all_pairs.split(header)[1].splitlines()],
            [*expected, '1 OtherType._once2'],
        )
        legacy, pairs = repeated_pairs.split(header)
        self.assertCountEqual([line.strip() for line in pairs.splitlines()], expected)
        self.assertIn('    3 AttributeError run', legacy.splitlines())

    def test_cap_counts_only_structured_truncation_per_call(self):
        capped = {'details': {'truncation': {'truncated': True}}}
        marker = '[Showing last 10 lines of 20]'
        results = [
            ('read', capped, 'partial file'),
            ('read', {'details': None}, 'file'),
            ('read', {'details': [capped['details']]}, 'file'),
            ('read', {'details': {'truncation': True}}, 'file'),
            ('read', {'details': {'truncation': {'truncated': False}}}, 'file'),
            ('read', {'details': {'truncation': {'truncated': 1}}}, 'file'),
            ('grep', {'details': {'matchLimitReached': 5}}, 'matches'),
            ('grep', {'details': {'linesTruncated': True}}, 'matches'),
            ('pyrun_eval', capped, marker),
            ('pyrun_eval', {}, marker),
            ('pyrun_eval', {}, '[The first 3.6KB of 13.6KB (lines 1-88) are missing here. Full output: /tmp/x.log]\n\nend'),
        ]
        messages = []
        for index, (tool, fields, text) in enumerate(results):
            call_id = f'call-{index}'
            messages.append({'role': 'assistant', 'content': [{'type': 'toolCall', 'id': call_id}]})
            messages.append(
                {
                    'role': 'toolResult',
                    'toolCallId': call_id,
                    'toolName': tool,
                    'content': [{'type': 'text', 'text': text}],
                    **fields,
                }
            )
        with tempfile.TemporaryDirectory() as root:
            write_transcript(Path(root, 'session.jsonl'), messages)
            output = run_report(root)

        table = output.split('\n\n', 1)[0]
        self.assertEqual(
            [' '.join(line.split()) for line in table.splitlines()],
            [
                'tool calls failed cut hours kchars cap',
                'read 6 0 0 0.00 0 1',
                'pyrun_eval 3 0 3 0.00 0 1',
                'grep 2 0 0 0.00 0 0',
            ],
        )
