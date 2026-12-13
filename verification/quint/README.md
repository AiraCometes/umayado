# Timeline verification

Run `sh verification/quint/verify.sh` with Node 24 and Java 21. The script
installs the locked dependencies and downloads Apalache on first use.
`python verification/quint/faults.py` checks that five mutations are detected.
It checks four transitions per mutation by default. Exit 0 means each
counterexample named the expected invariant. Exit 1 means a mutation passed.
Exit 2 means injection or verification failed. Check the diagnostic before
interpreting the result.

`quint verify` checks the six invariants for up to eight transitions with
packet timestamps from 0 through 5. `quint test` also replays five explicit
traces, including recovery at timestamp 7. Longer simulations sample paths.

The Rust test `quint_loss_traces` replays the same five traces at 1 kHz.
One model tick spans 30 seconds, so two ticks reach the 60-second silence
limit exactly. Rust drains silence in one-second chunks. The model combines
those chunks into one transition. It covers ordered timestamps and unknown
stream length. Short gaps and exact lengths have separate Rust tests.
