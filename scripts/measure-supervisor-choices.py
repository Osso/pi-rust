#!/usr/bin/env python3
"""Count agreement with human Supervisor question answers without printing their text."""

import argparse
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sqlite3


CHOICE_SCORES = (
    "exact_label_match",
    "other_offered_label",
    "custom_agreement",
    "offered_prediction_for_custom_answer",
    "custom_prediction_for_offered_answer",
)
# The answer text that leaves the choice to the agent: it agrees with each option, so it is not scored.
DELEGATION = "Choose the best answer based on the available evidence and proceed."
HUMAN_OUTCOMES = ("offered", "custom", "delegated", "abstention", "no_options", "multi_select", "invalid")
REQUEST_OUTCOMES = ("no_response", "excluded", "invalid_response", "invalid_payload", "original", "revised")
UNAVAILABLE = object()


def counts(*keys):
    return dict.fromkeys(keys, 0)


def new_cohort():
    return {
        "human": counts(*HUMAN_OUTCOMES),
        "prediction": counts(*CHOICE_SCORES, "unavailable", "abstention", "invalid"),
        "recommended": counts(*CHOICE_SCORES, "unmarked", "ambiguous"),
        "matched_set": {
            "questions": 0,
            "prediction": counts(*CHOICE_SCORES),
            "recommended": counts(*CHOICE_SCORES),
        },
    }


def decode(raw):
    try:
        return json.loads(raw)
    except (TypeError, ValueError, RecursionError):
        return None


def human_response(raw):
    if raw is None:
        return "no_response", None
    response = decode(raw)
    if not isinstance(response, dict) or not isinstance(response.get("kind"), str):
        return "invalid_response", None
    if response["kind"] != "answer" or response.get("answeredBy") not in ("user", "local"):
        return "excluded", None
    answers = response.get("answers")
    if not isinstance(answers, dict):
        return "invalid_response", None
    if "revisedAt" not in response:
        return "original", answers
    if not isinstance(response["revisedAt"], str):
        return "invalid_response", None
    return "revised", answers


def question_text(question):
    if isinstance(question, dict) and isinstance(question.get("question"), str):
        return question["question"]
    return None


def question_options(question):
    options, multi = question.get("options"), question.get("multiSelect")
    if multi is not None and not isinstance(multi, bool):
        return "invalid", ()
    if options is None or options == []:
        return "no_options", ()
    if not isinstance(options, list):
        return "invalid", ()
    labels = [option.get("label") if isinstance(option, dict) else None for option in options]
    if not all(isinstance(label, str) for label in labels) or len(set(labels)) != len(labels):
        return "invalid", ()
    return ("multi_select" if multi else None), labels


def human_choice(answers, text, labels):
    if text not in answers:
        return "abstention", None
    entry = answers[text]
    answer = entry.get("answer") if isinstance(entry, dict) else None
    if not isinstance(answer, str):
        return "invalid", None
    if not answer.strip():
        return "abstention", None
    if answer in labels:
        return "offered", labels.index(answer) + 1
    if answer.strip() == DELEGATION:
        return "delegated", None
    return "custom", 0


def prediction_slots(raw, size):
    if raw is None:
        return [UNAVAILABLE] * size
    slots = decode(raw)
    if not isinstance(slots, list) or len(slots) != size:
        return ["invalid"] * size
    return slots


def score_choice(choice, actual):
    if choice == 0:
        return "custom_agreement" if actual == 0 else "custom_prediction_for_offered_answer"
    if actual == 0:
        return "offered_prediction_for_custom_answer"
    return "exact_label_match" if choice == actual else "other_offered_label"


def score_prediction(choice, actual, labels):
    if choice is UNAVAILABLE:
        return "unavailable"
    if choice is None:
        return "abstention"
    if type(choice) is not int or not 0 <= choice <= min(4, len(labels)):
        return "invalid"
    return score_choice(choice, actual)


def score_recommended(actual, labels):
    marked = [index for index, label in enumerate(labels, 1) if label.rstrip().endswith("(Recommended)")]
    if not marked:
        return "unmarked"
    if len(marked) != 1:
        return "ambiguous"
    return score_choice(marked[0], actual)


def count_choices(cohort, actual, labels, choice):
    prediction = score_prediction(choice, actual, labels)
    recommended = score_recommended(actual, labels)
    cohort["prediction"][prediction] += 1
    cohort["recommended"][recommended] += 1
    if prediction in CHOICE_SCORES and recommended in CHOICE_SCORES:
        paired = cohort["matched_set"]
        paired["questions"] += 1
        paired["prediction"][prediction] += 1
        paired["recommended"][recommended] += 1


def count_questions(cohort, questions, answers, raw_prediction):
    occurrences = Counter(map(question_text, questions))
    for question, choice in zip(questions, prediction_slots(raw_prediction, len(questions))):
        text = question_text(question)
        if text is None or occurrences[text] != 1:
            cohort["human"]["invalid"] += 1
            continue
        outcome, labels = question_options(question)
        actual = None
        if outcome is None:
            outcome, actual = human_choice(answers, text, labels)
        cohort["human"][outcome] += 1
        if actual is not None:
            count_choices(cohort, actual, labels, choice)


def add_coverage(cohort):
    human = cohort["human"]
    cohort["coverage"] = {
        "eligible_questions": human["offered"] + human["custom"],
        "prediction": sum(cohort["prediction"][score] for score in CHOICE_SCORES),
        "recommended": sum(cohort["recommended"][score] for score in CHOICE_SCORES),
    }


def measure(db):
    columns = {row[1] for row in db.execute("PRAGMA table_info(supervisor_requests)")}
    has_prediction = "question_prediction_json" in columns
    prediction = "question_prediction_json" if has_prediction else "NULL"
    report = {
        "prediction_column": has_prediction,
        "requests": counts(*REQUEST_OUTCOMES),
        "original": new_cohort(),
        "revised": new_cohort(),
    }
    for payload, response, slots in db.execute(
        f"SELECT payload_json, response_json, {prediction} FROM supervisor_requests WHERE kind = ?",
        ("question",),
    ):
        outcome, answers = human_response(response)
        if answers is not None:
            payload = decode(payload)
            questions = payload.get("questions") if isinstance(payload, dict) else None
            if isinstance(questions, list) and questions:
                count_questions(report[outcome], questions, answers, slots)
            else:
                outcome = "invalid_payload"
        report["requests"][outcome] += 1
    for cohort in (report["original"], report["revised"]):
        add_coverage(cohort)
    return report


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=(
            "Print JSON counts for stored user and local answers, including answers on cancelled "
            "requests. The revised cohort has a revisedAt marker. Coverage counts questions with "
            "an offered or custom answer and a valid choice for each method. The matched set only "
            "counts questions covered by both. Missing or blank single-select answers are "
            "abstentions. An answer that leaves the choice to the agent is counted as delegated, not scored. A stored 0 predicts custom, null abstains, and 1–4 select an offered "
            "label. The baseline uses one label ending in (Recommended). The counts do not "
            "measure approval or harmfulness."
        ),
    )
    parser.add_argument("database", type=Path, help="path to the local control.sqlite database (read-only)")
    args = parser.parse_args()
    try:
        uri = args.database.absolute().as_uri() + "?mode=ro"
        with closing(sqlite3.connect(uri, uri=True)) as db:
            db.execute("BEGIN")
            report = measure(db)
    except (OSError, sqlite3.Error):
        parser.exit(1, "error: cannot read supervisor requests from the SQLite database\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
