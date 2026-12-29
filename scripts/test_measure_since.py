from pathlib import Path
import tempfile
import unittest

from scripts.test_measure_tool_results import run_report, write_transcript


SCRIPTS = Path(__file__).resolve().parent


class ReportSinceTest(unittest.TestCase):
    def test_cli_since_compares_instants_and_skips_undated_entries(self):
        dated = [
            ('2026-12-21T23:59:59.999Z', 'before'),
            ('2026-12-22T00:00:00.000Z', 'boundary'),
            ('2026-12-21T19:00:00.001-05:00', 'after'),
        ]
        reports = ('list-user-messages', 'measure-main-delegation', 'measure-browser-cli-failures')
        with tempfile.TemporaryDirectory() as root:
            for cutoff in (None, '2026-12-22', '2026-12-22T00:00:00Z', '2026-12-21T19:00:00-05:00'):
                messages, timestamps = [], []
                entries = [*dated, (None, 'undated')] if cutoff else dated
                for timestamp, label in entries:
                    messages.extend([
                        {'role': 'user', 'content': label},
                        {'role': 'assistant', 'model': 'model', 'content': [
                            {'type': 'toolCall', 'name': 'spawn_agent', 'id': f'spawn-{label}',
                             'arguments': {'agentType': 'explore'}},
                            {'type': 'toolCall', 'name': 'browser-cli', 'id': f'browse-{label}',
                             'arguments': {'commands': [['snapshot']]}},
                        ]},
                        {'role': 'toolResult', 'toolName': 'browser-cli', 'toolCallId': f'browse-{label}',
                         'isError': True, 'content': [{'type': 'text', 'text': 'Error: timeout\n'
                                                    'browser-cli command 1 exited with code 1'}]},
                    ])
                    timestamps.extend([timestamp] * 3)
                write_transcript(Path(root, 'session.jsonl'), messages, timestamps=timestamps)

                args = [root, '--since', cutoff] if cutoff else [root]
                count = 2 if cutoff else 3
                for report, expected in zip(reports, (
                    f'{count} messages in 1 files', "{'spawn explore': 2, 'other': 2}",
                    f'calls {count}, failed {count}',
                )):
                    with self.subTest(report=report, since=cutoff):
                        self.assertIn(expected, run_report(*args, script=SCRIPTS / f'{report}.py'))
