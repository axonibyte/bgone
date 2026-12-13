#!/bin/sh
# Mutation check for `bgone check`.
#
# Every assertion added for the check subcommand is worth exactly as much as
# the bug it would catch. This applies each named mutant below to a scratch
# copy of the tree, runs the one test that is supposed to guard against it,
# and requires that test to FAIL. The same tests must PASS on the unmutated
# copy first, or a "kill" would be a test that fails whatever the code says.
#
# Verdicts, per mutant:
#   KILLED       the named test failed under the mutant        (what we want)
#   SURVIVED     the named test passed under the mutant        (a gap)
#   NO-COMPILE   the mutant does not build; not a kill, counted apart
#   NOT-APPLIED  the sed matched nothing, so nothing was tested
#   NOT-RUN      the test filter matched no test, so nothing was tested
#
# Exit status is 0 only when every mutant is KILLED.
#
# The scratch copy is a `git worktree` of HEAD with the live tree's src/,
# tests/ and Cargo.* laid over it, so uncommitted work is what gets checked
# and the shared tree is never touched. The mutated file is restored from a
# byte copy, not from git, because git would restore HEAD and not the overlay.
# The target directory is shared across mutants so each one is an incremental
# rebuild, not a cold one.
#
# Usage: tests/mutations/run.sh            (from anywhere inside the repo)
#        CARGO_TARGET_DIR=... tests/mutations/run.sh   to reuse a build cache

set -u

REPO=$(cd "$(dirname "$0")/../.." && pwd)
SCRATCH=$(mktemp -d "${TMPDIR:-/tmp}/bgone-mutants.XXXXXX") || exit 2
WT=$SCRATCH/tree
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SCRATCH/target}"
RESULTS=$SCRATCH/results
: > "$RESULTS"

cleanup() {
    cd "$REPO" || exit 2
    git worktree remove --force "$WT" >/dev/null 2>&1
    rm -rf "$SCRATCH"
}
trap cleanup EXIT INT TERM

git -C "$REPO" worktree add --detach -q "$WT" HEAD || exit 2
for p in src tests Cargo.toml Cargo.lock; do
    rm -rf "$WT/$p"
    cp -R "$REPO/$p" "$WT/$p" || exit 2
done
cd "$WT" || exit 2

# Runs the named test(s) and prints how many ran and the exit status, so a
# filter that matched nothing cannot read as a pass.
#   run_test <cargo test args...>   ->  sets RAN (count) and RC
run_test() {
    out=$SCRATCH/test.out
    cargo test --locked --quiet "$@" >"$out" 2>&1
    RC=$?
    # `--quiet` prints one "running N tests" line per test binary; a filter
    # matching nothing prints "running 0 tests".
    RAN=$(awk '/^running [0-9]+ tests?$/ { n += $2 } END { print n + 0 }' "$out")
}

# The clean tree first: every guarding test must pass before a failure under
# a mutant means anything.
echo "== clean tree"
clean_ok=1
for target in "--lib check::tests::" "--lib reader::tests::" "--test cli_tests test_check_"; do
    # shellcheck disable=SC2086
    run_test $target
    if [ "$RC" -ne 0 ] || [ "$RAN" -eq 0 ]; then
        echo "clean tree: $target did not pass (ran $RAN, rc $RC)"
        sed -n '1,60p' "$SCRATCH/test.out"
        clean_ok=0
    else
        echo "clean: $target  $RAN passed"
    fi
done
[ "$clean_ok" -eq 1 ] || exit 1

killed=0; survived=0; nocompile=0; notapplied=0; notrun=0

# mutant <name> <file> <sed script> <cargo test args>
mutant() {
    name=$1; file=$2; script=$3; shift 3
    orig=$SCRATCH/orig
    cp "$file" "$orig" || exit 2
    sed "$script" "$orig" > "$file"
    if cmp -s "$orig" "$file"; then
        verdict=NOT-APPLIED; notapplied=$((notapplied + 1))
    else
        # Build apart from running, so a mutant that does not compile is not
        # mistaken for one the test caught.
        if ! cargo test --locked --quiet --no-run "$@" >"$SCRATCH/build.out" 2>&1; then
            verdict=NO-COMPILE; nocompile=$((nocompile + 1))
        else
            run_test "$@"
            if [ "$RAN" -eq 0 ]; then
                verdict=NOT-RUN; notrun=$((notrun + 1))
            elif [ "$RC" -eq 0 ]; then
                verdict=SURVIVED; survived=$((survived + 1))
            else
                verdict=KILLED; killed=$((killed + 1))
            fi
        fi
    fi
    mv "$orig" "$file" || exit 2
    printf '%-28s %-12s %s\n' "$name" "$verdict" "$*" | tee -a "$RESULTS"
}

echo "== mutants"

# -- the diff itself (src/check.rs) ------------------------------------------
mutant drop-removed-arm src/check.rs \
    's#\.filter(|name| !current\.contains(name\.as_str()))#.filter(|_| false)#' \
    --lib check::tests::a_removed_option_is_reported_by_name
mutant drop-new-arm src/check.rs \
    's#\.filter(|(name, _)| !recorded\.contains(name))#.filter(|_| false)#' \
    --lib check::tests::a_new_option_is_reported_with_the_trees_default
mutant invert-default-state src/check.rs \
    's#if \*on { "on" } else { "off" }#if *on { "off" } else { "on" }#' \
    --lib check::tests::a_new_option_is_reported_with_the_trees_default
mutant invert-default-state-cli src/check.rs \
    's#if \*on { "on" } else { "off" }#if *on { "off" } else { "on" }#' \
    --test cli_tests test_check_reports_a_new_options_default_from_the_tree
mutant loaded-state-as-default src/check.rs \
    's#(opt\.name\.clone(), opt\.default_on)#(opt.name.clone(), opt.enabled)#' \
    --lib check::tests::a_graph_is_checked_port_by_port_in_origin_order
mutant unconfigured-as-no-drift src/check.rs \
    's#None => return Drift::Unconfigured,#None => return Drift::None,#' \
    --lib check::tests::a_port_with_options_and_no_file_is_unconfigured
mutant unconfigured-as-no-drift-cli src/check.rs \
    's#None => return Drift::Unconfigured,#None => return Drift::None,#' \
    --test cli_tests test_check_prints_one_line_per_drifted_port_and_exits_one
mutant unparseable-as-no-drift src/check.rs \
    's#=> return Drift::Unparseable,#=> return Drift::None,#' \
    --lib check::tests::a_file_that_records_nothing_is_unparseable
mutant unreadable-as-no-drift src/check.rs \
    's#return Drift::Unreadable;#return Drift::None;#' \
    --lib check::tests::an_unreadable_port_is_reported_not_passed
mutant unreadable-as-no-drift-cli src/check.rs \
    's#return Drift::Unreadable;#return Drift::None;#' \
    --test cli_tests test_check_prints_one_line_per_drifted_port_and_exits_one
mutant unreadable-not-counted src/check.rs \
    's#Drift::Unreadable => summary\.unreadable += 1,#Drift::Unreadable => {}#' \
    --lib check::tests::an_unreadable_port_is_reported_not_passed
mutant exit-zero-on-drift src/check.rs \
    's#u8::from(self\.drifted() > 0)#u8::from(false)#' \
    --lib check::tests::the_summary_counts_every_verdict_and_decides_the_exit_status
mutant skip-sort src/check.rs \
    '/reports\.sort_by(|a, b| a\.origin\.cmp(&b\.origin));/d' \
    --lib check::tests::a_graph_is_checked_port_by_port_in_origin_order
mutant reverse-sort src/check.rs \
    's#a\.origin\.cmp(&b\.origin)#b.origin.cmp(\&a.origin)#' \
    --lib check::tests::a_graph_is_checked_port_by_port_in_origin_order
mutant check-stranded-ports src/check.rs \
    's#\.filter(|p| graph\.is_live(&p\.origin))#.filter(|_| true)#' \
    --lib check::tests::a_graph_is_checked_port_by_port_in_origin_order

# -- the record read from the file (src/reader.rs) ---------------------------
mutant header-ignored src/reader.rs \
    's#Some(list) => list\.iter()\.cloned()\.collect(),#Some(_) => self.states.keys().cloned().collect(),#' \
    --lib check::tests::the_header_is_the_record_not_the_states
mutant empty-header-is-nothing src/reader.rs \
    's#self\.complete_list\.is_none() && self\.states\.is_empty()#self.recorded_options().is_empty()#' \
    --lib check::tests::a_port_with_no_options_and_no_file_is_nothing

# -- the command (src/main.rs) ------------------------------------------------
mutant exit-zero-on-drift-cli src/main.rs \
    's#Ok(ExitCode::from(summary\.exit_code()))#Ok(ExitCode::SUCCESS)#' \
    --test cli_tests test_check_prints_one_line_per_drifted_port_and_exits_one
mutant error-exits-one src/main.rs \
    's#return Ok(ExitCode::from(2));#return Ok(ExitCode::from(1));#' \
    --test cli_tests test_check_exits_two_when_the_tree_is_missing
mutant missing-tree-not-an-error src/main.rs \
    '/^fn check(/,/^fn main(/ s#if !oracle\.tree_readable() {#if false {#' \
    --test cli_tests test_check_exits_two_when_the_tree_is_missing
mutant lines-to-stderr src/main.rs \
    's#writeln!(out, "{line}")?;#eprintln!("{line}");#' \
    --test cli_tests test_check_prints_one_line_per_drifted_port_and_exits_one

# -- prune (src/prune.rs, src/main.rs) ---------------------------------------
# Each of these is a way the command could quietly do the wrong thing to a
# user's file, which is the only kind of bug that matters in a writer.
# The "never writes a new option" half is guaranteed by construction --
# prune_content only ever deletes -- and asserted by the snapshot comparison.
# What a mutant can reach is whether the new option is REPORTED, which is the
# difference between a run that left work and a run that looks finished.
mutant prune-hides-the-new-option src/prune.rs \
    's#new.into_iter().map(|(n, _)| n).collect::<Vec<_>>()#Vec::new()#' \
    --test cli_tests test_prune_never_answers_a_new_option
mutant prune-keeps-the-stale-line src/prune.rs \
    's|if stale.contains(name) {|if false {|' \
    --test cli_tests test_prune_removes_only_the_option_the_tree_dropped
mutant prune-ignores-the-complete-list src/prune.rs \
    's#} else if let Some((prefix, names, suffix)) = complete_list_parts(line) {#} else if let Some((prefix, names, suffix)) = None::<(\&str, \&str, \&str)> {#' \
    --test cli_tests test_prune_removes_only_the_option_the_tree_dropped
mutant prune-dry-run-writes src/prune.rs \
    's#if !dry \&\& result.content != before {#if result.content != before {#' \
    --test cli_tests test_prune_dry_run_writes_nothing_and_exits_one
mutant prune-touches-unconfigured src/prune.rs \
    's#if stale.is_empty() {#if false {#' \
    --test cli_tests test_prune_leaves_an_unconfigured_port_alone
mutant prune-invents-a-newline src/prune.rs \
    's#if ends_with_newline \&\& !out.is_empty() {#if !out.is_empty() {#' \
    --lib prune::tests::a_missing_trailing_newline_is_not_invented
mutant prune-rewrites-a-comment src/prune.rs \
    's|if line\[..at\].trim_start().starts_with|if false \&\& line[..at].trim_start().starts_with|' \
    --lib prune::tests::a_commented_list_is_not_rewritten
mutant prune-matches-a-similar-variable src/prune.rs \
    's#if !rest\[..eq\].chars().all(|c| c.is_whitespace() || c == .+.) {#if false {#' \
    --lib prune::tests::a_similarly_named_variable_is_not_the_list
mutant prune-exit-zero-with-new src/prune.rs \
    's#if self.left_new > 0 || (self.dry \&\& self.pruned > 0) {#if false {#' \
    --test cli_tests test_prune_never_answers_a_new_option

echo "== summary"
total=$((killed + survived + nocompile + notapplied + notrun))
echo "$total mutants: $killed killed, $survived survived, $nocompile did not compile, $notapplied not applied, $notrun not run"
[ "$killed" -eq "$total" ]
