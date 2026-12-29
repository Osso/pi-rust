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
                    {'role': 'toolResult', 'toolCallId': 'call', 'toolName': 'read',
                     'isError': True, 'content': [{'type': 'text', 'text': 'Not found'}]},
                ]
                with (folder / f'{name}.jsonl').open('w') as log:
                    for sec, message in enumerate(messages):
                        entry = {'type': 'message', 'timestamp': f'2026-12-{day}T00:00:0{sec}Z',
                                 'id': f'{name}-{sec}', 'message': message}
                        print(json.dumps(entry), file=log)
            output = io.StringIO()
            with patch.object(sys, 'argv', [str(SCRIPT), '--min', '2', *roots]), redirect_stdout(output):
                runpy.run_path(str(SCRIPT), run_name='__main__')
            self.assertIn('2    2 latest:latest-1 read: Not found', output.getvalue())
