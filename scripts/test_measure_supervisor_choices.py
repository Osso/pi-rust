import json
from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("measure-supervisor-choices.py")
A, B = "PRIVATE A (Recommended)", "PRIVATE B"


def question(number, labels=(A, B), **fields):
    return {
        "question": f"PRIVATE question {number}?",
        "options": [{"label": label} for label in labels] if labels is not None else None,
        **fields,
    }


def response(questions, labels, source="user", **fields):
    return {
        "kind": "answer",
        "answeredBy": source,
        "answers": {
            item["question"]: {"answer": label, "reason": "PRIVATE reason"}
            for item, label in reversed(list(zip(questions, labels)))
            if label is not None
        },
        **fields,
    }


def create_table(db, predictions=True):
    prediction = ", question_prediction_json TEXT" if predictions else ""
    db.execute(f"""
        CREATE TABLE supervisor_requests (
            id INTEGER PRIMARY KEY, kind TEXT, status TEXT, sender_session_id TEXT,
            project_id TEXT, payload_json TEXT, response_json TEXT {prediction}
        )
    """)


def insert(db, questions, answer, *prediction, kind="question", status="completed"):
    columns = ", question_prediction_json" if prediction else ""
    values = (
        kind, status, "PRIVATE session ID", "PRIVATE project",
        json.dumps({"questions": questions}), json.dumps(answer) if answer is not None else None,
        *(json.dumps(slots) if slots is not None else None for slots in prediction),
    )
    parameters = ", ".join("?" for _ in values)
    db.execute(f"""
        INSERT INTO supervisor_requests
        (kind, status, sender_session_id, project_id, payload_json, response_json {columns})
        VALUES ({parameters})
    """, values)


class SupervisorChoices(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "PRIVATE db?#.sqlite"

    def run_cli(self, *args):
        return subprocess.run(
            [sys.executable, "-B", str(SCRIPT), *args], capture_output=True, text=True,
        )

    def read_report(self):
        result = self.run_cli(str(self.path))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, "")
        self.assertNotIn("PRIVATE", result.stdout)
        return json.loads(result.stdout)

    def test_counts_paired_choices_and_corrections_from_live_wal(self):
        group = [question(index) for index in range(4)]
        revised = [question(4)]
        second_marked = "PRIVATE second (Recommended)"
        unmatched = [question(5, ("PRIVATE unmarked", B)), question(6, (A, second_marked))]
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("PRAGMA journal_mode = WAL")
            create_table(db)
            with db:
                insert(db, group, response(group, [B, A, B, "PRIVATE custom"], "local"),
                       [2, 2, 0, 1], status="cancelled")
                insert(db, revised, response(revised, [f" {B}"], revisedAt="PRIVATE datetime"), [0])
                insert(db, unmatched, response(unmatched, [B, second_marked]), [2, 2])
                insert(db, group, response(group, [A] * 4, "supervisor"), [1] * 4)
                insert(db, group, response(group, [A] * 4), [1] * 4, kind="approval_review")
                insert(db, group, {"kind": "error", "reason": "PRIVATE cancellation"}, None, status="cancelled")
            report = self.read_report()

        self.assertTrue(report["prediction_column"])
        self.assertEqual(report["requests"], {
            "no_response": 0, "excluded": 2, "invalid_response": 0,
            "invalid_payload": 0, "original": 2, "revised": 1,
        })
        original = report["original"]
        self.assertEqual(original["human"]["offered"], 5)
        self.assertEqual(original["human"]["custom"], 1)
        self.assertEqual(original["coverage"], {"eligible_questions": 6, "prediction": 6, "recommended": 4})
        self.assertEqual(original["prediction"]["exact_label_match"], 3)
        self.assertEqual(original["recommended"]["unmarked"], 1)
        self.assertEqual(original["recommended"]["ambiguous"], 1)
        self.assertEqual(original["matched_set"], {
            "questions": 4,
            "prediction": {
                "exact_label_match": 1, "other_offered_label": 1, "custom_agreement": 0,
                "offered_prediction_for_custom_answer": 1, "custom_prediction_for_offered_answer": 1,
            },
            "recommended": {
                "exact_label_match": 1, "other_offered_label": 2, "custom_agreement": 0,
                "offered_prediction_for_custom_answer": 1, "custom_prediction_for_offered_answer": 0,
            },
        })
        corrected = report["revised"]["matched_set"]
        self.assertEqual(corrected["questions"], 1)
        self.assertEqual(corrected["prediction"]["custom_agreement"], 1)
        self.assertEqual(corrected["prediction"]["other_offered_label"], 0)
        self.assertEqual(corrected["recommended"]["offered_prediction_for_custom_answer"], 1)

    def test_counts_unscored_questions_and_invalid_data(self):
        mixed = [question(0), question(1), question(2, None), question(3, multiSelect=True)]
        bad_answers = [question(4), question(5, (A, A)), question(6), question(7)]
        one = [question(8)]
        delegated = [question(9)]
        delegation = "Choose the best answer based on the available evidence and proceed."
        with closing(sqlite3.connect(self.path)) as db, db:
            create_table(db)
            insert(db, mixed, response(mixed, [" ", None, "PRIVATE text", f"{A}, {B}"]), [1, None, None, None])
            insert(db, bad_answers, response(bad_answers, [17, A, A, A]), [1, 1, True, 3])
            insert(db, delegated, response(delegated, [delegation]), [1])
            for prediction in ([None], None, [1, 2], "PRIVATE malformed prediction"):
                insert(db, one, response(one, [A]), prediction)
            insert(db, one, {"kind": "answer", "answeredBy": "user"}, None)
            insert(db, None, response(one, [A]), None)
            insert(db, one, None, None, status="pending")
            db.execute("UPDATE supervisor_requests SET response_json = ? WHERE status = 'pending'",
                       ("{ PRIVATE malformed JSON",))
            insert(db, one, None, None, status="pending")

        report = self.read_report()
        self.assertEqual(report["requests"], {
            "no_response": 1, "excluded": 0, "invalid_response": 2,
            "invalid_payload": 1, "original": 7, "revised": 0,
        })
        original = report["original"]
        self.assertEqual(original["human"], {
            "offered": 6, "custom": 0, "delegated": 1, "abstention": 2, "no_options": 1,
            "multi_select": 1, "invalid": 2,
        })
        self.assertEqual(original["prediction"]["invalid"], 4)
        self.assertEqual(original["prediction"]["abstention"], 1)
        self.assertEqual(original["prediction"]["unavailable"], 1)
        self.assertEqual(original["recommended"]["exact_label_match"], 6)
        self.assertEqual(original["coverage"], {"eligible_questions": 6, "prediction": 0, "recommended": 6})
        self.assertEqual(original["matched_set"]["questions"], 0)

    def test_old_database_keeps_baseline_without_writes(self):
        one = [question(0)]
        with closing(sqlite3.connect(self.path)) as db, db:
            create_table(db, predictions=False)
            insert(db, one, response(one, [A]))
        before = self.path.read_bytes()
        report = self.read_report()
        self.assertEqual(self.path.read_bytes(), before)
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])
        self.assertFalse(report["prediction_column"])
        original = report["original"]
        self.assertEqual(original["prediction"]["unavailable"], 1)
        self.assertEqual(original["recommended"]["exact_label_match"], 1)
        self.assertEqual(original["coverage"], {"eligible_questions": 1, "prediction": 0, "recommended": 1})
        self.assertEqual(original["matched_set"]["questions"], 0)

    def test_help_and_missing_database(self):
        help_result = self.run_cli("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("read-only", help_result.stdout)
        result = self.run_cli(str(self.path))
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot read supervisor requests", result.stderr)
        self.assertNotIn("PRIVATE", result.stderr)
        self.assertFalse(self.path.exists())


if __name__ == "__main__":
    unittest.main()
