//! Verifies that every documented command-line argument and switch parses into
//! the value `main` actually consumes, and that the non-interactive entry points
//! behave as documented when the real binary is invoked.
//!
//! NOTE: no test here invokes the binary with a resolvable origin. That path
//! enters the TUI, which grabs the controlling terminal (crossterm opens
//! `/dev/tty` directly) and would hang the suite. Those code paths are covered
//! at the library level in `integration_tests.rs`.

mod common;

use common::{write_mock_ports_tree, TempDir};

use clap::Parser;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use bgone::cli::{parse_ports_file, parse_ports_list, resolve_from, Cli, Commands};
use bgone::config::{save_groups, Config, Groups};

fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(std::iter::once("bgone").chain(args.iter().copied()))
        .unwrap_or_else(|e| panic!("failed to parse {:?}: {e}", args))
}

/// Resolves an argument list against a config parsed from TOML.
fn resolve(args: &[&str], toml: &str) -> Cli {
    let config = Config::parse(toml).unwrap_or_else(|e| panic!("bad test config: {e}"));
    resolve_from(
        std::iter::once("bgone").chain(args.iter().copied()),
        Some(&config),
    )
    .unwrap_or_else(|e| panic!("failed to resolve {args:?}: {e}"))
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bgone"))
        .args(args)
        .output()
        .expect("failed to execute bgone binary")
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

// ============================================================================
// 1. ARGUMENT PARSING - DEFAULTS
// ============================================================================

#[test]
fn test_defaults_match_documentation() {
    let cli = parse(&[]);

    assert_eq!(cli.db_path, PathBuf::from("bgone_cache.db"));
    assert_eq!(cli.options_dir, PathBuf::from("/var/db/ports"));
    assert_eq!(cli.make_conf, None);
    assert!(!cli.dry_run);
    assert!(!cli.force_reset);
    assert!(!cli.ignore_missing);
    assert_eq!(cli.file, None);
    assert!(cli.origins.is_empty());
    assert!(cli.command.is_none());
}

#[test]
fn test_index_subcommand_defaults() {
    let cli = parse(&["index"]);

    // The tree is named at the top level now, because configuring needs it too
    assert_eq!(cli.ports_dir, PathBuf::from("/usr/ports"));
    match cli.command {
        Some(Commands::Index { force, all, .. }) => {
            assert!(!force);
            assert!(!all);
        }
        _ => panic!("expected the index subcommand"),
    }
}

// ============================================================================
// 2. ARGUMENT PARSING - SHORT AND LONG FORMS
// ============================================================================

#[test]
fn test_short_switches_parse() {
    let cli = parse(&[
        "-d",
        "/tmp/cache.db",
        "-o",
        "/tmp/opts",
        "-m",
        "/tmp/make.conf",
        "-n",
        "-r",
        "-i",
        "-f",
        "/tmp/ports.txt",
        "www/nginx",
    ]);

    assert_eq!(cli.db_path, PathBuf::from("/tmp/cache.db"));
    assert_eq!(cli.options_dir, PathBuf::from("/tmp/opts"));
    assert_eq!(cli.make_conf, Some(PathBuf::from("/tmp/make.conf")));
    assert!(cli.dry_run);
    assert!(cli.force_reset);
    assert!(cli.ignore_missing);
    assert_eq!(cli.file, Some(PathBuf::from("/tmp/ports.txt")));
    assert_eq!(cli.origins, vec!["www/nginx".to_string()]);
}

#[test]
fn test_long_switches_parse_identically_to_short() {
    let short = parse(&[
        "-d",
        "a.db",
        "-o",
        "b",
        "-m",
        "c",
        "-n",
        "-r",
        "-i",
        "-f",
        "d",
        "www/nginx",
    ]);
    let long = parse(&[
        "--db-path",
        "a.db",
        "--options-dir",
        "b",
        "--make-conf",
        "c",
        "--dry-run",
        "--force-reset",
        "--ignore-missing",
        "--file",
        "d",
        "www/nginx",
    ]);

    assert_eq!(short.db_path, long.db_path);
    assert_eq!(short.options_dir, long.options_dir);
    assert_eq!(short.make_conf, long.make_conf);
    assert_eq!(short.dry_run, long.dry_run);
    assert_eq!(short.force_reset, long.force_reset);
    assert_eq!(short.ignore_missing, long.ignore_missing);
    assert_eq!(short.file, long.file);
    assert_eq!(short.origins, long.origins);
}

#[test]
fn test_multiple_origins_and_globs_are_collected() {
    let cli = parse(&["www/apache24", "www/py-*", "databases/postgresql16-server"]);

    assert_eq!(
        cli.origins,
        vec![
            "www/apache24".to_string(),
            "www/py-*".to_string(),
            "databases/postgresql16-server".to_string(),
        ]
    );
}

#[test]
fn test_index_subcommand_switches_parse() {
    for args in [
        vec!["index", "-p", "/mnt/ports", "-f"],
        vec!["index", "--ports-dir", "/mnt/ports", "--force"],
    ] {
        let cli = parse(&args);
        assert_eq!(
            cli.ports_dir,
            PathBuf::from("/mnt/ports"),
            "args: {:?}",
            args
        );
        match cli.command {
            Some(Commands::Index { force, .. }) => {
                assert!(force, "args: {:?}", args);
            }
            _ => panic!("expected the index subcommand for {:?}", args),
        }
    }
}

#[test]
fn test_db_path_is_accepted_on_either_side_of_the_subcommand() {
    // `index` writes to --db-path, so it has to be reachable from both positions.
    let before = parse(&["--db-path", "/tmp/cache.db", "index", "-p", "/mnt/ports"]);
    let after = parse(&["index", "-p", "/mnt/ports", "--db-path", "/tmp/cache.db"]);

    assert_eq!(before.db_path, PathBuf::from("/tmp/cache.db"));
    assert_eq!(after.db_path, PathBuf::from("/tmp/cache.db"));
}

#[test]
fn test_unknown_switch_is_rejected() {
    assert!(Cli::try_parse_from(["bgone", "--not-a-real-flag"]).is_err());
}

// ============================================================================
// 3. PORT-LIST FILE (-f / --file)
// ============================================================================

#[test]
fn test_ports_file_parses_mixed_delimiters_and_comments() {
    let temp = TempDir::new("cli_ports_file");
    let ports_file = temp.join("my_ports.txt");

    std::fs::write(
        &ports_file,
        "# Core infrastructure\n\
         www/apache24, databases/postgresql16-server  lang/python311 # inline comment\n\
         \n\
         \t# Wildcards\n\
         www/py-*,\tnet/curl\n",
    )
    .unwrap();

    let origins = parse_ports_file(&ports_file).unwrap();

    assert_eq!(
        origins,
        vec![
            "www/apache24",
            "databases/postgresql16-server",
            "lang/python311",
            "www/py-*",
            "net/curl",
        ]
    );
}

#[test]
fn test_ports_file_missing_is_an_error() {
    let temp = TempDir::new("cli_missing_file");
    let missing = temp.join("does-not-exist.txt");

    assert!(parse_ports_file(&missing).is_err());
}

#[test]
fn test_collect_targets_merges_positional_origins_with_file_entries() {
    let temp = TempDir::new("cli_collect");
    let ports_file = temp.join("ports.txt");
    std::fs::write(&ports_file, "net/curl\nwww/py-*\n").unwrap();

    let file_arg = ports_file.to_str().unwrap();
    let cli = parse(&["www/apache24", "-f", file_arg]);
    let targets = cli.collect_targets().unwrap();

    assert_eq!(
        targets,
        vec![
            "www/apache24".to_string(),
            "net/curl".to_string(),
            "www/py-*".to_string(),
        ]
    );
}

#[test]
fn test_collect_targets_without_file_returns_positional_origins() {
    let cli = parse(&["www/apache24", "net/curl"]);
    assert_eq!(
        cli.collect_targets().unwrap(),
        vec!["www/apache24".to_string(), "net/curl".to_string()]
    );
}

#[test]
fn test_ports_list_ignores_fully_commented_and_blank_content() {
    assert!(parse_ports_list("# nothing here\n\n   \n#more\n").is_empty());
}

// ============================================================================
// 4. BINARY BEHAVIOUR (non-interactive paths only)
// ============================================================================

/// Every key the footer advertises must be explained by `--help`.
///
/// The other direction is checked by hand below; this one is checked
/// mechanically because the footer is a single line that is easy to edit
/// without remembering that the help text exists.
#[test]
fn test_every_key_on_the_footer_is_explained_in_help() {
    let help = stdout_of(&run(&["--help"]));

    for hint in bgone::ui::FOOTER_ACTION_KEYS
        .lines()
        .flat_map(|row| row.split('|'))
    {
        let key = hint.split_whitespace().next().unwrap_or_default();
        // How the footer's shorthand is spelled out in the help text
        let spelled = match key {
            "^S" => "Ctrl + S",
            "^L" => "Ctrl + L",
            "^R" => "Ctrl + R",
            "^G" => "Ctrl + G",
            "Shift+H" => "Shift + H",
            "Bksp" => "Backspace",
            other => other,
        };
        assert!(
            help.contains(spelled),
            "footer advertises {key:?} but --help never explains {spelled:?}"
        );
    }
}

#[test]
fn test_help_documents_every_switch() {
    let out = run(&["--help"]);
    assert!(out.status.success());

    let help = stdout_of(&out);
    for expected in [
        "-d, --db-path",
        "-o, --options-dir",
        "-m, --make-conf",
        "-n, --dry-run",
        "-r, --force-reset",
        "-i, --ignore-missing",
        "-f, --file",
        "-h, --help",
        "-V, --version",
        "index",
        "[ORIGIN]...",
    ] {
        assert!(help.contains(expected), "`--help` is missing {expected}");
    }

    // Keybindings advertised in the footer must be advertised here too
    for binding in [
        "Ctrl + L",
        "Ctrl + R",
        "Ctrl + S",
        "Ctrl + F",
        "Shift + Up / Down",
        "Tab / Shift + Tab",
        "=  /  -",
        "+  /  _",
        "++ /  __",
        "o  /  s",
        "Backspace",
    ] {
        assert!(help.contains(binding), "`--help` is missing {binding}");
    }

    // Each expansion width must be described, not just listed
    for explanation in [
        "Just the row under the cursor",
        "That row and everything nested inside it",
        "The whole list",
    ] {
        assert!(
            help.contains(explanation),
            "`--help` lists the expansion keys without explaining {explanation:?}"
        );
    }

    // Relationships are references rather than nesting, so the keys that follow
    // them have to be discoverable from --help
    for explanation in ["jump to that port's own entry", "Go back the way you came"] {
        assert!(
            help.contains(explanation),
            "`--help` does not explain how to follow a relationship: {explanation:?}"
        );
    }

    // Retired bindings must not linger in the help
    for line in help.lines().map(str::trim) {
        for retired in ["e / E", "c / C", "] / [", "} / {"] {
            assert!(
                !line.starts_with(retired),
                "help still advertises the retired binding {retired:?}: {line}"
            );
        }
    }
}

#[test]
fn test_index_help_documents_its_switches() {
    let out = run(&["index", "--help"]);
    assert!(out.status.success());

    let help = stdout_of(&out);
    assert!(help.contains("-p, --ports-dir"));
    assert!(help.contains("-f, --force"));
    assert!(help.contains("-d, --db-path"));
}

#[test]
fn test_version_switch() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert!(stdout_of(&out).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn test_no_origins_prints_help_and_exits_cleanly() {
    let temp = TempDir::new("cli_no_origins");
    let db = temp.join("cache.db");

    let out = run(&["-d", db.to_str().unwrap()]);

    assert!(out.status.success());
    let stdout = stdout_of(&out);
    assert!(stdout.contains("Usage: bgone"));
    assert!(stdout.contains("--ignore-missing"));
}

#[test]
fn test_index_writes_to_the_requested_db_path() {
    let temp = TempDir::new("cli_index");
    let ports_root = write_mock_ports_tree(&temp);
    let db = temp.join("cache.db");

    let out = run(&[
        "index",
        "--all",
        "--ports-dir",
        ports_root.to_str().unwrap(),
        "--db-path",
        db.to_str().unwrap(),
    ]);

    assert!(
        out.status.success(),
        "index failed: {}",
        stderr_of(&out) + &stdout_of(&out)
    );
    assert!(stdout_of(&out).contains("Preheating 1 port"));
    assert!(db.exists(), "--db-path was ignored by the index subcommand");
}

/// `--force` empties the memo. Nothing is lost by that: a miss costs one
/// evaluation, and the memo refills itself.
#[test]
fn test_index_force_empties_the_memo() {
    let temp = TempDir::new("cli_index_force");
    let ports_root = write_mock_ports_tree(&temp);
    let db = temp.join("cache.db");
    let db_arg = db.to_str().unwrap();
    let ports_arg = ports_root.to_str().unwrap();

    // A remembered reply, put there by hand so this does not depend on a
    // FreeBSD `make` being present to produce a real one
    assert!(run(&["index", "--all", "-p", ports_arg, "-d", db_arg])
        .status
        .success());
    remember(&db, "www/nginx");
    assert_eq!(reply_count(&db), 1);

    let out = run(&["index", "--all", "-p", ports_arg, "-d", db_arg, "--force"]);
    assert!(out.status.success());
    assert_eq!(reply_count(&db), 0, "--force did not empty the memo");
}

#[test]
fn test_force_reset_switch_empties_the_memo() {
    let temp = TempDir::new("cli_force_reset");
    let db = temp.join("cache.db");
    let db_arg = db.to_str().unwrap();

    run(&["-d", db_arg]);
    remember(&db, "www/nginx");
    assert_eq!(reply_count(&db), 1);

    // No origins, so this exits after printing help - but -r still wipes it
    assert!(run(&["-d", db_arg, "--force-reset"]).status.success());
    assert_eq!(reply_count(&db), 0, "--force-reset did not empty the memo");
}

/// Puts one reply in the memo, so emptying it is observable.
fn remember(db: &Path, origin: &str) {
    let conn = Connection::open(db).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO reply (origin, target, mtime, options_key, reply)
         VALUES (?1, 'host', 1, '', 'x')",
        rusqlite::params![origin],
    )
    .unwrap();
}

#[test]
fn test_unresolvable_origin_exits_with_an_error() {
    let temp = TempDir::new("cli_unknown_origin");
    let db = temp.join("cache.db");

    let out = run(&["-d", db.to_str().unwrap(), "nonexistent/port"]);
    let err = stderr_of(&out);

    assert_eq!(out.status.code(), Some(1));
    // Whichever way it failed — no such port, or no tree to look in — the
    // message has to name what was asked for and say why it could not answer.
    assert!(err.contains("nonexistent/port"), "said: {err}");
    assert!(
        err.contains("No matching ports found") || err.contains("Could not evaluate"),
        "said: {err}"
    );
}

#[test]
fn test_missing_ports_file_exits_with_an_error() {
    let temp = TempDir::new("cli_missing_ports_file");
    let db = temp.join("cache.db");
    let missing = temp.join("nope.txt");

    let out = run(&["-d", db.to_str().unwrap(), "-f", missing.to_str().unwrap()]);

    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_of(&out).contains("Error reading ports file"));
}

#[test]
fn test_ignore_missing_still_fails_when_nothing_resolves() {
    let temp = TempDir::new("cli_ignore_missing");
    let db = temp.join("cache.db");

    let out = run(&[
        "-d",
        db.to_str().unwrap(),
        "--ignore-missing",
        "nonexistent/one",
        "nonexistent/two",
    ]);

    let err = stderr_of(&out);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        err.contains("No matching ports found") || err.contains("Could not evaluate"),
        "said: {err}"
    );
}

fn reply_count(db: &Path) -> i64 {
    let conn = Connection::open(db).unwrap();
    conn.query_row("SELECT COUNT(*) FROM reply", [], |r| r.get(0))
        .unwrap()
}

// ============================================================================
// 5. CONFIG FILE (delta over defaults, under explicit arguments)
// ============================================================================

/// The three-way rule: a default applies when nothing else speaks, the config
/// beats the default, and an explicitly-passed argument beats the config.
#[test]
fn test_config_sits_between_defaults_and_explicit_arguments() {
    // Nothing set anywhere: the built-in default stands
    assert_eq!(resolve(&[], "").options_dir, PathBuf::from("/var/db/ports"));

    // Config speaks, the command line does not
    assert_eq!(
        resolve(&[], r#"options_dir = "/from/config""#).options_dir,
        PathBuf::from("/from/config")
    );

    // Both speak: the command line wins
    assert_eq!(
        resolve(&["-o", "/from/cli"], r#"options_dir = "/from/config""#).options_dir,
        PathBuf::from("/from/cli")
    );
}

/// Flags go through the same rule. They only work because `ArgAction::SetTrue`
/// gives them an implicit default, so an unpassed flag is distinguishable from
/// one passed as false.
#[test]
fn test_a_boolean_flag_follows_the_same_precedence() {
    assert!(!resolve(&[], "").ignore_missing, "default is off");
    assert!(resolve(&[], "ignore_missing = true").ignore_missing);
    assert!(
        resolve(&["-i"], "ignore_missing = false").ignore_missing,
        "passing the flag beats a config that turns it off"
    );
}

/// A config is a delta: whatever it omits keeps whatever it would otherwise
/// have had, and omission is never itself an error.
#[test]
fn test_a_partial_config_leaves_everything_else_alone() {
    let cli = resolve(&[], r#"ignore_missing = true"#);

    assert!(cli.ignore_missing);
    assert_eq!(cli.options_dir, PathBuf::from("/var/db/ports"));
    assert_eq!(cli.db_path, PathBuf::from("bgone_cache.db"));
    assert!(cli.make_conf.is_none());
    assert!(cli.file.is_none());
    assert!(!cli.dry_run);
    assert!(cli.origins.is_empty());

    // ...and an entirely empty config changes nothing at all
    assert_eq!(resolve(&[], "").options_dir, resolve(&[], "").options_dir);
}

/// `origins` and `--file` are separate arguments, so a config supplying one and
/// a command line supplying the other leaves both in play.
#[test]
fn test_config_origins_and_command_line_file_both_apply() {
    let cli = resolve(&["-f", "/cli/list"], r#"origins = ["www/nginx"]"#);
    assert_eq!(cli.origins, vec!["www/nginx"]);
    assert_eq!(cli.file, Some(PathBuf::from("/cli/list")));

    // Explicit origins replace the config's rather than appending to them
    let cli = resolve(&["www/apache24"], r#"origins = ["www/nginx"]"#);
    assert_eq!(cli.origins, vec!["www/apache24"]);
}

/// `ports_dir` is global, so it resolves the same whichever side of the
/// subcommand it was typed on — and it resolves for a plain configure run,
/// which now needs the tree just as much.
#[test]
fn test_config_reaches_the_ports_dir_on_either_side_of_the_subcommand() {
    let from_config = resolve(&["index"], r#"ports_dir = "/from/config""#);
    assert_eq!(from_config.ports_dir, PathBuf::from("/from/config"));

    let configuring = resolve(&["www/nginx"], r#"ports_dir = "/from/config""#);
    assert_eq!(configuring.ports_dir, PathBuf::from("/from/config"));

    for args in [
        vec!["index", "--ports-dir", "/from/cli"],
        vec!["--ports-dir", "/from/cli", "index"],
    ] {
        let explicit = resolve(&args, r#"ports_dir = "/from/config""#);
        assert_eq!(
            explicit.ports_dir,
            PathBuf::from("/from/cli"),
            "args: {args:?}"
        );
    }
}

/// A misspelled key does nothing, which is much harder to notice than a
/// failure, so it is refused and the message names both the key and the
/// alternatives.
#[test]
fn test_an_unknown_config_key_is_refused_by_name() {
    let err = Config::parse(r#"options_dirr = "/typo""#)
        .expect_err("an unknown key must not be accepted")
        .to_string();
    assert!(err.contains("options_dirr"), "message was: {err}");
    assert!(err.contains("options_dir"), "message was: {err}");
}

/// Naming a config that is not there is a mistake worth reporting rather than a
/// silent fall back to defaults.
#[test]
fn test_a_missing_config_file_is_an_error() {
    let out = run(&["--config", "/nonexistent/bgone.toml", "www/nginx"]);
    assert!(!out.status.success());
    let err = stderr_of(&out);
    assert!(err.contains("Could not read config file"), "stderr: {err}");
}

// ============================================================================
// 6. CONFIG WRITE-BACK (a file a person maintains)
// ============================================================================

fn groups_of(pairs: &[(&str, &[&str])]) -> Groups {
    pairs
        .iter()
        .map(|(name, members)| {
            (
                name.to_string(),
                members.iter().map(|m| m.to_string()).collect(),
            )
        })
        .collect()
}

/// Saving a group must not cost the user their comments, their key order, or
/// any setting unrelated to groups.
#[test]
fn test_saving_groups_leaves_the_rest_of_the_file_alone() {
    let temp = TempDir::new("config_save");
    let path = temp.path.join("bgone.toml");

    let original = "\
# Where poudriere reads options from for the HEAD tree
options_dir = \"/usr/local/etc/poudriere.d/HEAD-options\"

# The list I actually build
file = \"/usr/local/etc/poudriere.d/port-list\"
ignore_missing = true
";
    std::fs::write(&path, original).unwrap();

    save_groups(
        &path,
        &groups_of(&[(
            "php-extensions",
            &["lang/php83-extensions", "lang/php84-extensions"],
        )]),
    )
    .unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written.contains("# Where poudriere reads options from for the HEAD tree"),
        "comments were lost:\n{written}"
    );
    assert!(written.contains("# The list I actually build"));
    assert!(written.contains(r#"options_dir = "/usr/local/etc/poudriere.d/HEAD-options""#));
    assert!(written.contains("ignore_missing = true"));
    assert!(written.contains("[groups]"));

    // ...and it still loads, with everything intact
    let reloaded = Config::parse(&written).unwrap();
    assert_eq!(reloaded.ignore_missing, Some(true));
    assert_eq!(
        reloaded.groups["php-extensions"],
        vec!["lang/php83-extensions", "lang/php84-extensions"]
    );
}

/// Saving when there is no config yet creates one holding just the groups.
#[test]
fn test_saving_groups_creates_a_config_from_nothing() {
    let temp = TempDir::new("config_create");
    let path = temp.path.join("new.toml");

    save_groups(&path, &groups_of(&[("db", &["databases/redis"])])).unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    let reloaded = Config::parse(&written).unwrap();
    assert_eq!(reloaded.groups["db"], vec!["databases/redis"]);
    assert!(reloaded.options_dir.is_none(), "nothing else invented");
}

/// An existing config that cannot be read must not be rewritten as
/// groups-only: what is there is unknown, not absent. Only a genuinely
/// missing file starts from nothing.
#[test]
fn saving_groups_refuses_an_unreadable_config() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new("config_unreadable");
    let path = temp.path.join("bgone.toml");
    std::fs::write(&path, "options_dir = \"/somewhere\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

    // Root ignores mode bits; there is nothing to observe in that case.
    if std::fs::read_to_string(&path).is_ok() {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }

    let result = save_groups(&path, &groups_of(&[("db", &["databases/redis"])]));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert!(result.is_err(), "an unreadable config must refuse the save");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "options_dir = \"/somewhere\"\n",
        "the user's config must survive untouched"
    );
}

/// Re-saving replaces the groups rather than accumulating them, and dropping the
/// last group takes the table with it.
#[test]
fn test_saving_replaces_the_groups_table() {
    let temp = TempDir::new("config_replace");
    let path = temp.path.join("bgone.toml");

    save_groups(
        &path,
        &groups_of(&[("a", &["www/one"]), ("b", &["www/two"])]),
    )
    .unwrap();
    save_groups(&path, &groups_of(&[("a", &["www/one", "www/three"])])).unwrap();

    let reloaded = Config::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(reloaded.groups.len(), 1, "the dropped group must be gone");
    assert_eq!(reloaded.groups["a"], vec!["www/one", "www/three"]);

    save_groups(&path, &Groups::new()).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        !written.contains("[groups]"),
        "an empty table should not linger:\n{written}"
    );
    assert!(Config::parse(&written).unwrap().groups.is_empty());
}

/// Every long option exists in the README.
///
/// This has drifted twice: `--jail-arch` and friends, then the `--poudriere-*`
/// family, both landed in `--help` while the README's option listing went stale.
/// A flag nobody can find is not far off a flag that does not exist — the whole
/// reason the first index on a real builder resolved as the host was that its
/// arguments were documented somewhere the walkthrough never sent you.
///
/// Checked mechanically rather than by remembering, in the same spirit as
/// `test_every_key_on_the_footer_is_explained_in_help`.
#[test]
fn test_every_long_option_appears_in_the_readme() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"))
        .expect("README.md should be beside Cargo.toml");

    // Scoped to the option listing rather than the whole file. Mentioning a
    // flag in a walkthrough is not the same as listing it where someone goes
    // looking for what exists — and "documented, but not where you would look"
    // is precisely how this drifted the first time.
    let listing = readme
        .split("### Command-Line Options")
        .nth(1)
        .and_then(|rest| rest.split("### Examples").next())
        .expect("README should have a Command-Line Options section ending at Examples");

    let command = <Cli as clap::CommandFactory>::command();
    let mut flags: Vec<String> = Vec::new();
    fn collect(cmd: &clap::Command, into: &mut Vec<String>) {
        for arg in cmd.get_arguments() {
            if let Some(long) = arg.get_long() {
                into.push(format!("--{long}"));
            }
        }
    }
    collect(&command, &mut flags);
    for sub in command.get_subcommands() {
        collect(sub, &mut flags);
    }

    let missing: Vec<&String> = flags
        .iter()
        .filter(|flag| !listing.contains(flag.as_str()))
        .collect();

    assert!(
        missing.is_empty(),
        "these options are in --help but not in the README's option listing: {missing:?}"
    );
}

// ============================================================================
// 7. `bgone check` — the configure run without the interface
// ============================================================================
//
// These do invoke the binary with resolvable origins: `check` never enters the
// TUI, so it is the one path the real binary can be driven down end to end.
// The tree is a `common::Tree` fixture and `make` is its stub, put first on
// `PATH` for the child.

use common::{poudriere_etc, poudriere_tree_at, write_options_file, Tree};

/// Runs `bgone <before...> check <after...>` against `tree`, with the stub make
/// on `PATH`, the fixture's cache and `options_dir` as `-o`.
fn run_check(tree: &mut Tree, options_dir: &Path, before: &[&str], after: &[&str]) -> Output {
    let path = tree.path_with_make();
    let root = tree.root();
    let db = tree.db_path();
    let mut args: Vec<&str> = vec![
        "-p",
        root.to_str().unwrap(),
        "-d",
        db.to_str().unwrap(),
        "-o",
        options_dir.to_str().unwrap(),
    ];
    args.extend_from_slice(before);
    args.push("check");
    args.extend_from_slice(after);
    Command::new(env!("CARGO_BIN_EXE_bgone"))
        .args(&args)
        .env("PATH", path)
        .output()
        .expect("failed to execute bgone binary")
}

/// Every file under `dir`, with its bytes, so a before/after comparison sees
/// a new file, a deleted one and a changed one alike.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, into: &mut Vec<(PathBuf, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, into);
            } else {
                into.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

/// A port whose saved file records exactly what the tree defines, whichever
/// way each option was picked, is not drift: nothing on stdout, exit 0, and
/// the count on stderr says one port was looked at.
#[test]
fn test_check_exits_zero_when_nothing_has_changed() {
    let mut tree = Tree::new("cli_check_clean");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "DOCS", false, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["DOCS"], &["HTTP2"]);

    let out = run_check(&mut tree, &options_dir, &[], &["www/nginx"]);

    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("1 port(s) checked: 0 changed, 0 unconfigured, 0 unreadable"),
        "said: {}",
        stderr_of(&out)
    );
}

/// Every kind of drift the build set can have, on one run: an option added
/// and one removed on the requested port, a dependency with options and no
/// file, and a dependency make cannot read. One line each, origin order,
/// exactly these bytes, exit 1.
#[test]
fn test_check_prints_one_line_per_drifted_port_and_exits_one() {
    let mut tree = Tree::new("cli_check_drift");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "DOCS", false, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", false, "", "DEFINE", "");
    tree.add_port_dep("www/nginx", "devel/pcre2");
    tree.add_option("devel/pcre2", "JIT", true, "", "DEFINE", "");
    tree.add_port_dep("www/nginx", "security/openssl");
    tree.add_unevaluated_port("security/openssl");
    // A leaf with nothing to decide and no file: not drift, not a line.
    tree.add_port_dep("www/nginx", "devel/libz");

    let options_dir = tree.root().parent().unwrap().join("options");
    // Saved when nginx had HTTP2, DOCS and LEGACY; the tree now has HTTP3
    // instead of LEGACY.
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &["DOCS", "LEGACY"]);

    let out = run_check(&mut tree, &options_dir, &[], &["www/nginx"]);

    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "devel/pcre2 unconfigured\n\
         security/openssl unreadable\n\
         www/nginx new: HTTP3(off) removed: LEGACY\n"
    );
    assert!(
        stderr_of(&out).contains("4 port(s) checked: 1 changed, 1 unconfigured, 1 unreadable"),
        "said: {}",
        stderr_of(&out)
    );
}

/// The default printed for a new option is the tree's, not a guess: an
/// option the maintainer turns on prints (on).
#[test]
fn test_check_reports_a_new_options_default_from_the_tree() {
    let mut tree = Tree::new("cli_check_default");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &[]);

    let out = run_check(&mut tree, &options_dir, &[], &["www/nginx"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout_of(&out), "www/nginx new: HTTP3(on)\n");
}

/// Without a tree there is nothing to compare against — a remembered reply is
/// of some earlier tree — so this is an error, not a clean run, and exit 2
/// keeps it apart from "something drifted".
#[test]
fn test_check_exits_two_when_the_tree_is_missing() {
    let temp = TempDir::new("cli_check_no_tree");
    let db = temp.join("cache.db");
    let missing = temp.join("no-such-tree");

    let out = run(&[
        "-p",
        missing.to_str().unwrap(),
        "-d",
        db.to_str().unwrap(),
        "-o",
        temp.join("options").to_str().unwrap(),
        "check",
        "www/nginx",
    ]);

    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    let err = stderr_of(&out);
    assert!(err.contains("No ports tree at"), "said: {err}");
    assert!(err.contains("no-such-tree"), "said: {err}");
}

/// A target that resolves to nothing is an error too, unless --ignore-missing
/// says to carry on with what did match.
#[test]
fn test_check_exits_two_on_an_unresolvable_target_unless_told_to_ignore_it() {
    let mut tree = Tree::new("cli_check_unresolvable");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &[]);

    let out = run_check(&mut tree, &options_dir, &[], &["www/nginx", "www/nope"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("www/nope"),
        "said: {}",
        stderr_of(&out)
    );

    let out = run_check(
        &mut tree,
        &options_dir,
        &[],
        &["--ignore-missing", "www/nginx", "www/nope"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
}

/// A flavoured target is checked as that build: the closure is the flavour's,
/// so the dependency only `py312` has is checked and the default flavour's is
/// not.
#[test]
fn test_check_follows_a_flavoured_target_into_its_own_closure() {
    let mut tree = Tree::new("cli_check_flavour");
    tree.add_flavours("www/py-foo", &["py311", "py312"]);
    tree.add_flavour_dep("www/py-foo", "py311", "lang/python311");
    tree.add_flavour_dep("www/py-foo", "py312", "lang/python312");
    tree.add_option("lang/python311", "DEBUG", false, "", "DEFINE", "");
    tree.add_option("lang/python312", "DEBUG", false, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");

    let out = run_check(&mut tree, &options_dir, &[], &["www/py-foo@py312"]);

    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "lang/python312 unconfigured\n");
}

/// `-f` reads the same list `poudriere bulk -f` does, flavours included, and
/// its entries are checked alongside any named on the command line.
#[test]
fn test_check_reads_targets_from_a_file() {
    let mut tree = Tree::new("cli_check_file");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("mail/postfix", "TLS", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &[]);
    let list = tree.root().parent().unwrap().join("ports.txt");
    std::fs::write(&list, "# the build\nwww/nginx, mail/postfix\n").unwrap();

    let out = run_check(
        &mut tree,
        &options_dir,
        &["-f", list.to_str().unwrap()],
        &[],
    );

    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "mail/postfix unconfigured\n");
    assert!(
        stderr_of(&out).contains("2 port(s) checked"),
        "said: {}",
        stderr_of(&out)
    );
}

/// `--poudriere-ports HEAD` names the tree *and* the options directory, so
/// the files checked are the ones `poudriere bulk -p HEAD` will read.
#[test]
fn test_check_resolves_the_options_dir_from_a_poudriere_tree() {
    let mut tree = Tree::new("cli_check_poudriere");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", false, "", "DEFINE", "");
    tree.write_out();
    let temp = TempDir::new("cli_check_poudriere_etc");
    let etc = poudriere_etc(&temp, "etc");
    poudriere_tree_at(&etc, "HEAD", &tree.root());
    let options_dir = etc.join("poudriere.d").join("HEAD-options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &[]);

    let path = tree.path_with_make();
    let db = tree.db_path();
    let out = Command::new(env!("CARGO_BIN_EXE_bgone"))
        .args([
            "-d",
            db.to_str().unwrap(),
            "--poudriere-etc",
            etc.to_str().unwrap(),
            "--poudriere-ports",
            "HEAD",
            "check",
            "www/nginx",
        ])
        .env("PATH", path)
        .output()
        .expect("failed to execute bgone binary");

    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "www/nginx new: HTTP3(off)\n");
    assert!(
        stderr_of(&out).contains("HEAD-options"),
        "the options directory should be the tree's: {}",
        stderr_of(&out)
    );
}

/// `check` writes nothing: not an options file for the unconfigured port, not
/// a correction to the drifted one, not a make.conf. The options directory is
/// byte-identical after a run that found every kind of drift. The cache it may
/// fill, and does.
#[test]
fn test_check_never_writes_to_the_options_dir() {
    let mut tree = Tree::new("cli_check_readonly");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", false, "", "DEFINE", "");
    tree.add_port_dep("www/nginx", "devel/pcre2");
    tree.add_option("devel/pcre2", "JIT", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &["LEGACY"]);
    let make_conf = tree.root().parent().unwrap().join("make.conf");
    std::fs::write(&make_conf, "CFLAGS+=-O2\n").unwrap();

    let before = snapshot(&options_dir);
    let conf_before = std::fs::read(&make_conf).unwrap();
    let out = run_check(
        &mut tree,
        &options_dir,
        &["-m", make_conf.to_str().unwrap()],
        &["www/nginx"],
    );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "devel/pcre2 unconfigured\nwww/nginx new: HTTP3(off) removed: LEGACY\n"
    );

    assert_eq!(
        snapshot(&options_dir),
        before,
        "check wrote into the options dir"
    );
    assert_eq!(std::fs::read(&make_conf).unwrap(), conf_before);
    assert!(
        !options_dir.join("devel_pcre2").exists(),
        "an unconfigured port must not gain a file"
    );
    assert!(tree.db_path().exists(), "the cache should have been filled");
}

/// `check` LEAVES A STALE `_OPTIONS_READ` HEADER ALONE, which the test above
/// cannot see. Issue 5 reported that a real run against artifact-01 rewrote the
/// header of 286 of 581 files to the tree's current PKGNAME, and named the gap
/// that would hide it: every fixture writes the saved header and the stub's
/// PKGNAME as the same string, so no test had ever presented `check` with a
/// header that disagreed with the tree.
///
/// This test presents exactly that -- a saved file whose header names
/// `nginx-0.0.1` while the tree evaluates `nginx-1.0` -- and asserts the file
/// is byte-identical afterwards, header included.
///
/// IT PASSES, AND ISSUE 5 IS NOT REPRODUCIBLE. Measured on artifact-01 with
/// 0.7.1 against a copy of the live options directory: 585 files and 1743 ports
/// checked, the directory byte-identical by digest, no mtime moved; and with one
/// file's header hand-edited to `ANCIENT-0.0.0` beforehand, that header was
/// still `ANCIENT-0.0.0` after. `check` reaches no writer -- `exporter::
/// export_options` is called only from the configure path (main.rs) and never
/// from `check`. What rewrote those 286 files was a CONFIGURE run, which
/// refreshes the header by design after a ports update.
///
/// The test stays because the gap it closes was real: the suite could not have
/// told the difference, and now it can.
#[test]
fn test_check_leaves_a_stale_options_read_header_alone() {
    let mut tree = Tree::new("cli_check_stale_header");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    let dir = options_dir.join("www_nginx");
    std::fs::create_dir_all(&dir).unwrap();
    // the header names a version the tree no longer evaluates
    let stale = "# This file is auto-generated by bgone.\n                 # Options for nginx-0.0.1\n                 _OPTIONS_READ=nginx-0.0.1\n                 _FILE_COMPLETE_OPTIONS_LIST=HTTP2\n                 OPTIONS_FILE_SET+=HTTP2\n";
    let file = dir.join("options");
    std::fs::write(&file, stale).unwrap();

    let before = std::fs::read(&file).unwrap();
    let out = run_check(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "", "a stale header is not option drift");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "check rewrote the stale _OPTIONS_READ header"
    );
    assert_eq!(
        String::from_utf8(std::fs::read(&file).unwrap()).unwrap(),
        stale,
        "the header must still name nginx-0.0.1"
    );
}

/// Runs `bgone <before...> prune <after...>`, the same way `run_check` runs check.
fn run_prune(tree: &mut Tree, options_dir: &Path, before: &[&str], after: &[&str]) -> Output {
    let path = tree.path_with_make();
    let root = tree.root();
    let db = tree.db_path();
    let mut args: Vec<&str> = vec![
        "-p",
        root.to_str().unwrap(),
        "-d",
        db.to_str().unwrap(),
        "-o",
        options_dir.to_str().unwrap(),
    ];
    args.extend_from_slice(before);
    args.push("prune");
    args.extend_from_slice(after);
    Command::new(env!("CARGO_BIN_EXE_bgone"))
        .args(&args)
        .env("PATH", path)
        .output()
        .expect("failed to execute bgone binary")
}

/// `prune` removes the option the tree no longer defines and leaves every other
/// byte of the file where it was -- the header included, which is the thing
/// issue 5 was filed about.
#[test]
fn test_prune_removes_only_the_option_the_tree_dropped() {
    let mut tree = Tree::new("cli_prune_removed");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    let dir = options_dir.join("www_nginx");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("options");
    std::fs::write(
        &file,
        "# This file is auto-generated by bgone.\n         # Options for nginx-0.0.1\n         _OPTIONS_READ=nginx-0.0.1\n         _FILE_COMPLETE_OPTIONS_LIST=HTTP2 LEGACY\n         OPTIONS_FILE_SET+=HTTP2\n         OPTIONS_FILE_UNSET+=LEGACY\n",
    )
    .unwrap();

    let out = run_prune(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "www/nginx pruned: LEGACY\n");
    assert_eq!(
        String::from_utf8(std::fs::read(&file).unwrap()).unwrap(),
        "# This file is auto-generated by bgone.\n         # Options for nginx-0.0.1\n         _OPTIONS_READ=nginx-0.0.1\n         _FILE_COMPLETE_OPTIONS_LIST=HTTP2\n         OPTIONS_FILE_SET+=HTTP2\n",
        "the header, the comment and the kept option must all survive"
    );
    // and a second run has nothing to do, which is what makes it safe nightly
    let out = run_prune(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout_of(&out), "", "a pruned tree prunes again to nothing");
}

/// `-n` reports the same thing and writes nothing, so it can run in the
/// pre-flight that already reports drift.
#[test]
fn test_prune_dry_run_writes_nothing_and_exits_one() {
    let mut tree = Tree::new("cli_prune_dry");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &["LEGACY"]);

    let before = snapshot(&options_dir);
    let out = run_prune(&mut tree, &options_dir, &[], &["-n", "www/nginx"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "www/nginx would prune: LEGACY\n");
    assert_eq!(
        snapshot(&options_dir),
        before,
        "-n wrote to the options dir"
    );
}

/// A NEW option is a decision and prune refuses it: the file is untouched, the
/// port is named, and the run exits 1 so a caller cannot read it as finished.
#[test]
fn test_prune_never_answers_a_new_option() {
    let mut tree = Tree::new("cli_prune_new");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", false, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &[]);

    let before = snapshot(&options_dir);
    let out = run_prune(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "www/nginx left new: HTTP3\n");
    assert_eq!(
        snapshot(&options_dir),
        before,
        "a port whose only drift is a new option must not be written at all"
    );
}

/// Both halves at once: the stale one goes, the new one is named and left, and
/// the exit code reports that something still wants a person.
#[test]
fn test_prune_removes_the_stale_half_and_reports_the_new_half() {
    let mut tree = Tree::new("cli_prune_both");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    tree.add_option("www/nginx", "HTTP3", false, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    write_options_file(&options_dir, "www/nginx", &["HTTP2"], &["LEGACY"]);

    let out = run_prune(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(
        stdout_of(&out),
        "www/nginx pruned: LEGACY left new: HTTP3\n"
    );
    let text =
        String::from_utf8(std::fs::read(options_dir.join("www_nginx").join("options")).unwrap())
            .unwrap();
    assert!(!text.contains("LEGACY"), "the stale option should be gone");
    assert!(
        !text.contains("HTTP3"),
        "prune must not write the new option"
    );
    assert!(
        text.contains("OPTIONS_FILE_SET+=HTTP2"),
        "the kept choice stays"
    );
}

/// An unconfigured port has nothing to remove, and prune is not the command
/// that configures it: no file appears and nothing is claimed.
#[test]
fn test_prune_leaves_an_unconfigured_port_alone() {
    let mut tree = Tree::new("cli_prune_unconfigured");
    tree.add_option("www/nginx", "HTTP2", true, "", "DEFINE", "");
    let options_dir = tree.root().parent().unwrap().join("options");
    std::fs::create_dir_all(&options_dir).unwrap();

    let out = run_prune(&mut tree, &options_dir, &[], &["www/nginx"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        !options_dir.join("www_nginx").exists(),
        "prune must not create an options file"
    );
}

/// The shared switches read the same on either side of the subcommand, as
/// they do for `index`.
#[test]
fn test_check_accepts_the_shared_switches_after_the_subcommand() {
    let cli = parse(&[
        "check",
        "-o",
        "/tmp/opts",
        "-m",
        "/tmp/mc",
        "-i",
        "www/nginx",
    ]);
    assert_eq!(cli.options_dir, PathBuf::from("/tmp/opts"));
    assert_eq!(cli.make_conf, Some(PathBuf::from("/tmp/mc")));
    assert!(cli.ignore_missing);
    match cli.command {
        Some(Commands::Check { origins }) => assert_eq!(origins, vec!["www/nginx".to_string()]),
        _ => panic!("expected the check subcommand"),
    }

    // Typed after the subcommand still beats the config, as typed before does.
    let cli = resolve(
        &["check", "-o", "/typed", "www/nginx"],
        "options_dir = \"/from-config\"\nignore_missing = true\n",
    );
    assert_eq!(cli.options_dir, PathBuf::from("/typed"));
    assert!(
        cli.ignore_missing,
        "the config should still fill what was not typed"
    );
}

#[test]
fn test_check_help_documents_the_output_and_exit_codes() {
    let out = run(&["check", "--help"]);
    assert!(out.status.success());
    let help = stdout_of(&out);
    assert!(help.contains("new:"), "{help}");
    assert!(help.contains("unconfigured"), "{help}");
    assert!(help.contains("unreadable"), "{help}");
    assert!(
        help.contains("Exits 0 when nothing was printed, 1 when anything was, 2 on an error"),
        "{help}"
    );
}
