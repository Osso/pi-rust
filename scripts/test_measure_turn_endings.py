import collections
import json
from pathlib import Path
import runpy
import tempfile
import unittest


measure = runpy.run_path(str(Path(__file__).with_name('measure-turn-endings.py')))['measure']


class TurnEndings(unittest.TestCase):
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
