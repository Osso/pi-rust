from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from scripts.test_measure_tool_results import write_transcript


SCRIPTS = Path(__file__).resolve().parent
START = datetime(2026, 12, 29, tzinfo=timezone.utc)
SHARED_ID = '12345678-1234-4234-8234-123456789abc'
MOVED_ID = '87654321-4321-4321-8321-cba987654321'


def write_poll(path, session_id, duration, modified):
    path.parent.mkdir(parents=True, exist_ok=True)
    messages = [
        {
            'role': 'assistant',
            'content': [{
                'type': 'toolCall', 'name': 'pyrun_eval', 'id': session_id,
                'arguments': {'code': 'time.sleep(1)'},
            }],
        },
        {
            'role': 'toolResult', 'toolName': 'pyrun_eval', 'toolCallId': session_id,
            'content': [{'type': 'text', 'text': 'done'}],
        },
    ]
    with path.open('w', encoding='utf-8') as log:
        for offset, message in zip((0, duration), messages):
            entry = {
                'type': 'message', 'id': f'{session_id}-{message["role"]}',
                'timestamp': (START + timedelta(seconds=offset)).isoformat(),
                'message': message,
            }
            print(json.dumps(entry), file=log)
    mtime = START.timestamp() + modified
    os.utime(path, (mtime, mtime))


class NewestCopyReportsTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.live = Path(directory.name, 'sessions')
        self.moved = Path(directory.name, '.pi-move-old')
        self.newest = self.live / 'project' / f'2026-12-29T00-00-00-000Z_{SHARED_ID}.jsonl'
        self.older = self.moved / 'archive' / f'{SHARED_ID}.jsonl'
        write_poll(self.newest, SHARED_ID, 90, 2)
        write_poll(self.older, SHARED_ID, 360, 1)
        write_poll(self.moved / 'archive' / f'{MOVED_ID}.jsonl', MOVED_ID, 30, 3)
        self.root_orders = [(self.live, self.moved), (self.moved, self.live)]

    def report(self, name, roots):
        return subprocess.check_output(
            [sys.executable, '-B', str(SCRIPTS / f'measure-{name}.py'),
             '--since', START.date().isoformat(), *map(str, roots)],
            text=True,
        )

    def test_polls_attributes_each_session_to_its_selected_root(self):
        medians = {self.live: 90, self.moved: 30}
        for roots in self.root_orders:
            with self.subTest(roots=roots):
                sections = [section.splitlines() for section in self.report('polls', roots).strip().split('\n\n')]
                self.assertEqual(
                    [(lines[0], ' '.join(lines[2].split())) for lines in sections],
                    [(f'{root}: 1 requests, 0.0M token equivalents',
                      f'nothing named 1 calls 0.0 h, median {medians[root]} s') for root in roots],
                )

    def test_pyrun_time_uses_newest_duration_and_folder(self):
        for roots in self.root_orders:
            with self.subTest(roots=roots):
                kinds, folders, _ = self.report('pyrun-time', roots).strip().split('\n\n')
                self.assertEqual(' '.join(kinds.splitlines()[1].split()), 'sleep or poll 2 0.0 60.0 1')
                self.assertEqual(
                    [' '.join(line.split()) for line in folders.splitlines()[1:]],
                    ['project sleep or poll 1 0.0 90.0 1', 'archive sleep or poll 1 0.0 30.0 0'],
                )

    def test_tool_results_counts_newest_copy_and_moved_only_session(self):
        for roots in self.root_orders:
            with self.subTest(roots=roots):
                table = self.report('tool-results', roots).split('\n\n', 1)[0]
                self.assertEqual(
                    [' '.join(line.split()) for line in table.splitlines()[1:]],
                    ['pyrun_eval 2 0 0 0.03 0 0'],
                )

    def test_delegation_and_browser_count_only_the_newest_moved_copy(self):
        for path, agent, command in [(self.newest, 'explore', 'snapshot'), (self.older, 'browser', 'open')]:
            mtime = path.stat().st_mtime_ns
            write_transcript(path, [
                {'role': 'assistant', 'model': 'model', 'content': [
                    {'type': 'toolCall', 'name': 'spawn_agent', 'id': 'spawn',
                     'arguments': {'agentType': agent}},
                    {'type': 'toolCall', 'name': 'browser-cli', 'id': 'browse',
                     'arguments': {'commands': [[command]]}},
                ]},
                {'role': 'toolResult', 'toolName': 'browser-cli', 'toolCallId': 'browse',
                 'isError': True, 'content': [{'type': 'text', 'text': 'Error: timeout\n'
                                            'browser-cli command 1 exited with code 1'}]},
            ])
            os.utime(path, ns=(mtime, mtime))

        expected = {
            'main-delegation': [
                "project model sessions 1 {'spawn explore': 1, 'other': 1}",
                "agents started per day: {'2026-12-29': 1}",
                "archive None sessions 1 {'other': 1}",
                "agents started per day: {'2026-12-29': 0}",
            ],
            'browser-cli-failures': ['calls 1, failed 1', '1 1 snapshot Error: timeout [12-29..12-29]'],
        }
        for roots in self.root_orders:
            for report, lines in expected.items():
                with self.subTest(roots=roots, report=report):
                    output = self.report(report, roots)
                    self.assertEqual([' '.join(line.split()) for line in output.splitlines()], lines)
