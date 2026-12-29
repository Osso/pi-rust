import io
import json
import runpy
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('measure-tool-results.py')


def write_transcript(path, messages, day=29):
    with path.open('w') as log:
        for sec, message in enumerate(messages):
            entry = {
                'type': 'message',
                'timestamp': f'2026-12-{day}T00:00:{sec:02}Z',
                'id': f'{path.stem}-{sec}',
                'message': message,
            }
            print(json.dumps(entry), file=log)


def run_report(*args):
    output = io.StringIO()
    with patch.object(sys, 'argv', [str(SCRIPT), *args]), redirect_stdout(output):
        runpy.run_path(str(SCRIPT), run_name='__main__')
    return output.getvalue()


class ToolResultsTest(unittest.TestCase):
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
                'grep 2 0 0 0.00 0 0',
                'pyrun_eval 2 0 2 0.00 0 1',
            ],
        )
