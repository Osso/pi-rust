import collections
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
with patch.object(sys, 'path', [str(SCRIPTS), *sys.path]):
    measure = runpy.run_path(str(SCRIPTS / 'measure-turn-endings.py'))['measure']


class TurnEndings(unittest.TestCase):
    def test_copied_report_scripts_count_only_newest_session(self):
        session_id = '12345678-1234-4234-8234-123456789abc'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            moved, project = root / '.pi-move-new', root / 'project'
            moved.mkdir()
            project.mkdir()
            copies = (
                (moved / f'{session_id}.jsonl', 'newest', 2),
                (project / f'2026-12-01T12-34-56-789Z_{session_id}.jsonl', 'older', 1),
                (project / f'notes_{session_id}.jsonl', 'notes', 1),
            )
            for path, label, nanoseconds in copies:
                entries = [
                    {'role': 'user', 'content': f'Message from {label}.'},
                    {'role': 'assistant', 'model': label, 'stopReason': 'stop',
                     'content': [{'type': 'text', 'text': 'Done.'}]},
                ]
                path.write_text(''.join(json.dumps({
                    'id': str(index), 'type': 'message', 'timestamp': '2026-12-01T12:34:56Z', 'message': message,
                }) + '\n' for index, message in enumerate(entries)))
                mtime = 1_700_000_000_000_000_000 + nanoseconds
                os.utime(path, ns=(mtime, mtime))

            copied = root / 'scripts'
            copied.mkdir()
            for name in ('session_paths.py', 'measure-turn-endings.py', 'list-user-messages.py'):
                shutil.copyfile(SCRIPTS / name, copied / name)
            turns = subprocess.check_output(
                [sys.executable, '-B', str(copied / 'measure-turn-endings.py'), str(moved), str(project)],
                cwd=root, text=True,
            )
            messages = subprocess.check_output(
                [sys.executable, '-B', str(copied / 'list-user-messages.py'), str(moved), str(project)],
                cwd=root, text=True,
            )

        self.assertEqual(turns.splitlines(), [
            '2 files',
            "main newest {'first_plain_ends': 1, 'plain_ends': 1}",
            "main notes {'first_plain_ends': 1, 'plain_ends': 1}",
        ])
        self.assertEqual(messages.splitlines()[1::2], ['    Message from newest.', '    Message from notes.'])
        self.assertEqual(messages.splitlines()[-1], '2 messages in 2 files')

    def test_adjacent_windows_split_at_exact_millisecond(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'session.jsonl'
            entries = [
                {'id': model, 'timestamp': f'2026-12-27T12:{minute}Z', 'type': 'message',
                 'message': {'role': 'assistant', 'model': model, 'stopReason': 'stop',
                             'content': [{'type': 'text', 'text': 'Done.'}]}}
                for model, minute in [('before', '27:59.999'), ('after', '28:00.000')]
            ]
            path.write_text(''.join(json.dumps(entry) + '\n' for entry in entries))
            for flag, expected in [('--until', 'before'), ('--since', 'after')]:
                output = subprocess.check_output([
                    sys.executable, SCRIPTS / 'measure-turn-endings.py', directory, flag, '2026-12-27T12:28:00Z',
                ], text=True)
                self.assertEqual(output.splitlines(), [
                    '1 files', f"main {expected} {{'first_plain_ends': 1, 'plain_ends': 1}}",
                ])

    def test_supervisor_starts_another_turn(self):
        reply = {'type': 'message', 'message': {'role': 'assistant', 'model': 'opus', 'stopReason': 'stop',
                                               'content': [{'type': 'text', 'text': 'Done.'}]}}
        work = {'type': 'message', 'message': {'role': 'assistant', 'model': 'opus', 'stopReason': 'toolUse',
                                              'content': [{'type': 'toolCall', 'name': 'read'}]}}
        entries = [
            {'type': 'custom_message', 'customType': 'goal_context'},
            reply, work,
            {'type': 'message', 'message': {'role': 'toolResult', 'toolName': 'read'}},
            reply, work,
            {'type': 'message', 'message': {'role': 'toolResult', 'toolName': 'read'}},
            reply,
            {'type': 'custom', 'customType': 'supervisor-status'},
            {'type': 'custom_message', 'customType': 'supervisor'},
            work, reply,
            {'type': 'message', 'message': {'role': 'user'}},
            reply,
        ]
        counts = collections.defaultdict(collections.Counter)
        works_on = []
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'session.jsonl'
            path.write_text(''.join(json.dumps(dict(entry, id=str(i))) + '\n' for i, entry in enumerate(entries)))
            measure(path, '', counts, works_on)
        self.assertEqual(counts['main+goal', 'opus'], {
            'plain_then_work': 2, 'plain_ends': 3, 'first_plain_then_work': 1, 'first_plain_ends': 2,
        })
        self.assertEqual(works_on, ["session 1 main+goal opus calls=2 ['read']",
                                    "session 4 main+goal opus calls=1 ['read']"])
