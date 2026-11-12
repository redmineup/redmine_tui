# Benchmarks: tokens and calls per completed task

Reproduce: `cargo build && python3 scripts/bench/bench.py` (macOS: API keys go through the keychain; stdlib Python only).
It starts the mock Redmine (`scripts/stand/mock_redmine.py`) once per measured variant, runs the steps an agent would run,
checks that the task was really completed and writes this file's tables and `docs/benchmarks.raw.json`.
`python3 -I -m unittest discover -s scripts/bench` tests the helpers.

## What is measured

A **task** is something an agent must get done. Each task has several **variants**: different ways to reach the same answer
or end state with the raw Redmine REST API or with a CLI output mode. Every variant has an automatic success check (the
answer matches the raw API's, or the Server holds the new state and the verification says so). The headline number is
**tokens per successfully completed task** (`total task tokens x runs / successes`), not bytes per response: a format that
is small but loses what the task needs scores `n/a`.

| Task | Needs | Variants |
|---|---|---|
| T1 find my open issues | first 25 open issues assigned to me: id, subject, status | raw API; `--view full`; projected JSON (`--fields`); compact |
| T2 read the latest 5 notes of issue 4 | the 5 newest note texts | raw API (all journals); all notes (full); `--last 5 --fields` JSON and compact; `context issue --preset coding` |
| T3 move issue 2 to Resolved and verify | the Server shows Resolved and the answer proves it | raw API (status ids, PUT, GET: 3 requests); CLI update with full, projected, compact output (the CLI verifies by reloading) |
| T4 sync issue 777 after cursor 7703 | the 2 journals after the cursor | raw API (all journals, the agent filters); all journals (full); delta (`issue changes`); delta minimal compact |
| T5 latest 2 notes of issues 1, 2, 4 | notes of three issues | raw API (3 requests); 3 CLI calls; 1 `batch` call |

Metrics per variant: **calls** (commands the agent runs), **HTTP** requests the mock saw (its own log, so the CLI's internal
requests count), **output tokens** (what the agent reads back), **command tokens** (what it must write, including a batch
file), **total task tokens** (their sum), **bytes** of output, **latency** (wall time of all steps, median of the runs),
**success** and **errors** (non-zero exits or HTTP errors). Token and call numbers are identical across runs
(the script fails if they are not); only latency varies.

## Tokenizer

`heuristic-v1`, defined in `scripts/bench/bench.py`: a run of letters costs ceil(length/4), a run of digits ceil(length/3),
every other non-space character 1, a whitespace run 0 if it is one plain space and 1 otherwise. It is deterministic and
offline (`tiktoken` and model tokenizers need vocabularies that are not installed here), and it is **not** the tokenizer of any
model: real BPE merges frequent punctuation such as `":"` and `},{` and will count JSON with fewer tokens than this does, and
counts non-English text, UUIDs and code differently. Read the ratios between variants, not the absolute numbers, and do not
assume they transfer to another model. The `Bytes` column is tokenizer-free; it orders the variants like the token column does
except where two are close (T2 all notes vs raw API, T4 all journals vs raw API), which is the size of this approximation's error.

## Results

Debug build of the CLI (`target/debug`), mock Server on localhost, 3 runs per variant. Latency is dominated by starting the CLI
process and says nothing about a real Server's network time.

<!-- tables:start -->

### T1. Find my open issues (first 25: id, subject, status)

| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |
|---|---|---|---|---|---|---|---|---|---|---|---|
| raw Redmine JSON | 1 | 1 | 14,257 | 67 | **14,324** | 1.00x | 25,875 | 3.6 | 3/3 | 0 | **14,324** |
| CLI --view full | 1 | 1 | 7,692 | 29 | **7,721** | 0.54x | 13,023 | 26.3 | 3/3 | 0 | **7,721** |
| CLI projected JSON | 1 | 1 | 917 | 38 | **955** | 0.07x | 1,498 | 23.8 | 3/3 | 0 | **955** |
| CLI compact | 1 | 1 | 390 | 39 | **429** | 0.03x | 651 | 24.8 | 3/3 | 0 | **429** |

### T2. Read the latest 5 notes of issue 4

| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |
|---|---|---|---|---|---|---|---|---|---|---|---|
| raw Redmine JSON | 1 | 1 | 767 | 14 | **781** | 1.00x | 1,409 | 0.9 | 3/3 | 0 | **781** |
| CLI notes, all (full) | 1 | 1 | 952 | 21 | **973** | 1.25x | 1,635 | 20.5 | 3/3 | 0 | **973** |
| CLI projected JSON | 1 | 1 | 424 | 29 | **453** | 0.58x | 716 | 20.6 | 3/3 | 0 | **453** |
| CLI compact | 1 | 1 | 424 | 30 | **454** | 0.58x | 716 | 19.8 | 3/3 | 0 | **454** |
| CLI context (coding) | 1 | 1 | 352 | 25 | **377** | 0.48x | 878 | 25.9 | 3/3 | 0 | **377** |

### T3. Move issue 2 to Resolved and verify it

| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |
|---|---|---|---|---|---|---|---|---|---|---|---|
| raw Redmine JSON (3 requests) | 3 | 3 | 452 | 42 | **494** | 1.00x | 887 | 1.4 | 3/3 | 0 | **494** |
| CLI --view full | 1 | 4 | 46 | 29 | **75** | 0.15x | 80 | 21.9 | 3/3 | 0 | **75** |
| CLI projected JSON | 1 | 4 | 46 | 36 | **82** | 0.17x | 80 | 20.5 | 3/3 | 0 | **82** |
| CLI compact | 1 | 4 | 46 | 37 | **83** | 0.17x | 80 | 21.2 | 3/3 | 0 | **83** |

### T4. Sync issue 777: journals after cursor 7703

| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |
|---|---|---|---|---|---|---|---|---|---|---|---|
| raw Redmine JSON | 1 | 1 | 953 | 14 | **967** | 1.00x | 1,752 | 0.8 | 3/3 | 0 | **967** |
| CLI journals, all (full) | 1 | 1 | 979 | 21 | **1,000** | 1.03x | 1,687 | 22 | 3/3 | 0 | **1,000** |
| CLI delta (issue changes) | 1 | 1 | 417 | 21 | **438** | 0.45x | 720 | 24.8 | 3/3 | 0 | **438** |
| CLI delta, minimal compact | 1 | 1 | 349 | 27 | **376** | 0.39x | 594 | 27.5 | 3/3 | 0 | **376** |

### T5. Read the latest 2 notes of issues 1, 2 and 4

| Variant | Calls | HTTP | Output tokens | Command tokens | **Total task tokens** | vs raw | Bytes | Latency ms (median) | Success | Errors | **Tokens per success** |
|---|---|---|---|---|---|---|---|---|---|---|---|
| raw Redmine JSON (3 requests) | 3 | 3 | 1,915 | 42 | **1,957** | 1.00x | 3,534 | 1.2 | 3/3 | 0 | **1,957** |
| CLI, 3 separate calls | 3 | 3 | 577 | 87 | **664** | 0.34x | 962 | 64.4 | 3/3 | 0 | **664** |
| CLI batch, 1 call | 1 | 3 | 853 | 213 | **1,066** | 0.54x | 1,418 | 30.8 | 3/3 | 0 | **1,066** |

<!-- tables:end -->

## What the numbers say, and what they do not

- A projected or compact list (T1) answers the same question as the raw API in a small fraction of the tokens: Redmine's issue JSON
  carries dozens of fields per row that the task does not need. `--view full` still drops a good part.
- Notes (T2): the raw body is already small for a 7-note issue, so a naive "all notes" call is *not* cheaper than the raw API;
  `--last 5 --fields` and `context` are. `context` costs less than the projected notes here (it has no JSON envelope) and also carries
  the description, metadata and an explicit statement of what was left out. On an issue with hundreds of notes the gap grows; the mock's issues are small.
- Writes (T3): the CLI needs one call where a raw client needs three (status name to id, PUT, verify GET), at the price of one
  more HTTP request inside the CLI (it reads allowed statuses and reloads to verify). It saves the agent's tokens, not the Server's requests.
- Delta (T4): `issue changes` returns the journals after a cursor and the next cursor. It saves tokens (the Server still sends the whole
  issue: Redmine cannot filter journals, so no bandwidth is saved, see `docs/cli-contract.md`), and on a long journal the saving grows with it.
- Batch (T5): one `batch` call instead of three is fewer calls and one process start, but not fewer tokens: the agent writes the
  operations file and reads a per-item envelope. Use it to save round trips, not tokens.

## Limitations

- Token counts are an approximation of `heuristic-v1`, not a model's; no claim is made that they are model independent.
- "Total task tokens" counts only the command an agent writes and the output it reads. It leaves out the system prompt, the
  tool schema (a CLI needs `commands`/`schema` discovery or a skill, which costs tokens once per session; the raw API needs the
  agent to know Redmine's query syntax), the agent's own reasoning and any retry after a mistake. A raw-API agent can make
  mistakes the CLI prevents (wrong status id, a missed `include`), and none are simulated here.
- The raw-API variants use the most direct request. The mock implements only Redmine's `f[]`/`op[]`/`v[]` filters, so T1's raw
  request uses that long form (a real Server also accepts `assigned_to_id=me&status_id=open`, which is shorter).
- Fixtures are the mock's: small issues (at most 7 notes), one project, no paging pressure. Real issues with long
  descriptions and many journals make the raw API and the full views costlier, and the effect of `--last`, `context` and
  deltas larger. Nothing here measures a real Server, network time or rate limits.
- Latency is wall time of a debug build against localhost; use it only to see that the CLI adds a fixed per-process cost
  (tens of milliseconds) and that `batch` pays it once.
- The success checks test what the task needs (the right rows, the 5 newest notes, the changed state), not that nothing else
  came with it: they do not penalise an answer for extra noise, the token column does.
- Four tasks cover reads, a write and a delta; they are examples chosen before measuring, not a sample of real agent work.
