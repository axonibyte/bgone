# Mutation check for `bgone check`

Every assertion added with the `check` subcommand is worth exactly as much as
the bug it would catch. `run.sh` applies each named mutant below to a scratch
copy of the tree — a `git worktree` with the live `src/`, `tests/` and
`Cargo.*` laid over it, never the shared tree — runs the one test meant to
guard against it, and requires that test to fail. The same tests must pass on
the unmutated copy first.

```sh
tests/mutations/run.sh
CARGO_TARGET_DIR=/some/cache tests/mutations/run.sh   # reuse a build directory
```

The runner exits 0 only when every mutant is `KILLED`. A mutant that does not
compile is `NO-COMPILE`, not a kill, and is counted apart; a sed that matched
nothing is `NOT-APPLIED`; a test filter that matched no test is `NOT-RUN`.
Each of those four non-kill verdicts has been exercised with a control mutant
(a comment-only edit, a sed against text not in the file, a misspelled
identifier, a misspelled test name), and the runner reported each correctly
and exited 1.

## Kill table

Recorded from `tests/mutations/run.sh` on 2026-12-11 (FreeBSD, cargo 1.98.1),
at the commit that added this file. Mutants on `src/check.rs` unless named
otherwise. Rerun the script rather than trusting the table.

| Mutant | What it does | Guarding test | Verdict |
| --- | --- | --- | --- |
| `drop-removed-arm` | `removed` is always empty | `check::tests::a_removed_option_is_reported_by_name` | KILLED |
| `drop-new-arm` | `new` is always empty | `check::tests::a_new_option_is_reported_with_the_trees_default` | KILLED |
| `invert-default-state` | a new option prints `(off)` for on and `(on)` for off | `check::tests::a_new_option_is_reported_with_the_trees_default` | KILLED |
| `invert-default-state-cli` | the same, through the binary | `cli_tests::test_check_reports_a_new_options_default_from_the_tree` | KILLED |
| `loaded-state-as-default` | report the loaded state (make.conf applied) instead of the maintainer's default | `check::tests::a_graph_is_checked_port_by_port_in_origin_order` | KILLED |
| `unconfigured-as-no-drift` | a port with options and no file is clean | `check::tests::a_port_with_options_and_no_file_is_unconfigured` | KILLED |
| `unconfigured-as-no-drift-cli` | the same, through the binary | `cli_tests::test_check_prints_one_line_per_drifted_port_and_exits_one` | KILLED |
| `unparseable-as-no-drift` | a file naming no option is agreement | `check::tests::a_file_that_records_nothing_is_unparseable` | KILLED |
| `unreadable-as-no-drift` | a port make cannot read is clean | `check::tests::an_unreadable_port_is_reported_not_passed` | KILLED |
| `unreadable-as-no-drift-cli` | the same, through the binary | `cli_tests::test_check_prints_one_line_per_drifted_port_and_exits_one` | KILLED |
| `unreadable-not-counted` | the summary leaves unreadable ports out of the exit status | `check::tests::an_unreadable_port_is_reported_not_passed` | KILLED |
| `exit-zero-on-drift` | `Summary::exit_code` is always 0 | `check::tests::the_summary_counts_every_verdict_and_decides_the_exit_status` | KILLED |
| `skip-sort` | the report is left in graph order | `check::tests::a_graph_is_checked_port_by_port_in_origin_order` | KILLED |
| `reverse-sort` | the report is sorted descending | `check::tests::a_graph_is_checked_port_by_port_in_origin_order` | KILLED |
| `check-stranded-ports` | ports outside the live set are checked too | `check::tests::a_graph_is_checked_port_by_port_in_origin_order` | KILLED |
| `header-ignored` (`src/reader.rs`) | compare against the SET/UNSET names even when `_FILE_COMPLETE_OPTIONS_LIST` is present | `check::tests::the_header_is_the_record_not_the_states` | KILLED |
| `empty-header-is-nothing` (`src/reader.rs`) | an empty `_FILE_COMPLETE_OPTIONS_LIST=` reads as a file recording nothing | `check::tests::a_port_with_no_options_and_no_file_is_nothing` | KILLED |
| `exit-zero-on-drift-cli` (`src/main.rs`) | the binary exits 0 whatever the summary says | `cli_tests::test_check_prints_one_line_per_drifted_port_and_exits_one` | KILLED |
| `error-exits-one` (`src/main.rs`) | an error exits 1, indistinguishable from drift | `cli_tests::test_check_exits_two_when_the_tree_is_missing` | KILLED |
| `missing-tree-not-an-error` (`src/main.rs`) | a missing tree is not refused up front | `cli_tests::test_check_exits_two_when_the_tree_is_missing` | KILLED |
| `lines-to-stderr` (`src/main.rs`) | the drift lines go to stderr | `cli_tests::test_check_prints_one_line_per_drifted_port_and_exits_one` | KILLED |

```text
21 mutants: 21 killed, 0 survived, 0 did not compile, 0 not applied, 0 not run
```

## What this does not cover

The mutants are hand-named edits to the new code, not an exhaustive operator
sweep, so a survivor among edits nobody thought to list is not ruled out. The
stub `make` stands in for the framework throughout; whether the resolver
matches the real framework is the differential suite's question
(`tests/freebsd_tree_tests.rs`), not this one's.
