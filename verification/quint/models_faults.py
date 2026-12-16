#!/usr/bin/env python3
"""Runs the model-choice model against mutations that break what it claims.

Each fault is a change to `models.qnt` that a regression in `src/models.rs` or
`src/app.rs` could make too. See `mutations.py` for the flags and exit codes.

    python verification/quint/models_faults.py [--check-anchors] [--max-steps N]
"""

from __future__ import annotations

from mutations import Fault, main

FAULTS: list[Fault] = [
    Fault(
        "a model replaced between the hash and the load is used",
        "theLoadedModelsAreTheFixedOnes",
        "    s.phase == FIXED,\n    under(s.disk, s.jobChoice) == s.fixed,\n",
        "    s.phase == FIXED,\n",
        steps=3,
    ),
    Fault(
        "a job resumes another model's journal",
        "aJournalHoldsOnePairOfModels",
        "    s.identity == NONE or s.identity == s.fixed,\n",
        "",
        steps=7,
    ),
    Fault(
        "the detector is left out of the identity",
        "aJournalHoldsOnePairOfModels",
        "    s.identity == NONE or s.identity == s.fixed,\n",
        "    s.identity == NONE or s.identity.asr == s.fixed.asr,\n",
        steps=7,
    ),
    Fault(
        "a model of another task is chosen for recognition",
        "eachModelDoesItsTask",
        "    recognises(s.disk.get(s.nextChoice.asr)),\n",
        "",
        steps=3,
    ),
    Fault(
        "a job follows the choice made while it runs",
        "aJournalHoldsOnePairOfModels",
        '      .with("records", s.records.append(s.loaded))',
        '      .with("records", s.records.append(under(s.disk, s.nextChoice)))',
        steps=4,
    ),
    Fault(
        "a refusal discards the journal",
        "noProgressIsLost",
        "      s.identity != NONE and s.identity != s.fixed,\n    },\n"
        '    s\' = s.with("phase", IDLE),',
        "      s.identity != NONE and s.identity != s.fixed,\n    },\n"
        '    s\' = s.with("phase", IDLE).with("identity", NONE).with("records", List()),',
        steps=7,
    ),
    Fault(
        "a held file can be replaced",
        "aHeldFileStays",
        "    not(s.holds and s.phase != IDLE and "
        "Set(s.jobChoice.asr, s.jobChoice.vad).contains(name)),\n",
        "",
        steps=2,
    ),
    Fault(
        "an unusable candidate is fixed",
        "theFixedModelsAreUsable",
        "    s.usable.get(s.nextChoice.asr),\n"
        "    s.usable.get(s.nextChoice.vad),\n",
        "",
        steps=2,
    ),
]

if __name__ == "__main__":
    raise SystemExit(main(FAULTS, "models.qnt", __doc__ or ""))
