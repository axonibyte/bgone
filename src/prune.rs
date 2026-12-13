//! Removing, from a saved options file, the options the port no longer
//! defines — and nothing else.
//!
//! WHY THIS EXISTS AND WHY IT IS THIS NARROW (issue 6). `check` reports drift
//! and nothing can act on it without a terminal, which is wrong for the place
//! the report is read from: systems-roller's pre-flight runs `bgone check -i`
//! before every daily build on a host nobody is sitting at. The same ports
//! drift again the next morning and the only executable answer was to hand-edit
//! files whose first line says bgone generated them.
//!
//! `check`'s verdict has two halves and only one of them is mechanical:
//!
//!   new:      the tree defines an option the file lacks. A REAL DECISION. The
//!             maintainer's default is a starting point, not an answer, and
//!             writing it into the file would freeze today's default forever —
//!             a port whose default later changed would silently keep the old
//!             value because bgone had recorded it. Left to a person.
//!   removed:  the file records an option the tree no longer defines. NOT A
//!             DECISION AT ALL: there is no option left to hold a value. The
//!             ports framework already ignores the stale line, so the build is
//!             unaffected either way and the only cost is a report that never
//!             clears.
//!
//! So this module touches `removed` and refuses to touch `new`. That boundary
//! is the whole design: one mechanical edit with exactly one correct outcome,
//! not a policy engine.
//!
//! WHAT IT PRESERVES, because an options file is a user's record and not ours
//! to normalise: every line that is not being removed survives byte for byte,
//! in its original order, header and comments included. The rewrite is a line
//! filter plus one substitution inside `_FILE_COMPLETE_OPTIONS_LIST`, never a
//! regeneration from the parsed model — regenerating would quietly reformat
//! files bgone did not write, and would rewrite the `_OPTIONS_READ` header,
//! which is the defect issue 5 was filed about.

use std::collections::BTreeSet;

/// What pruning one file would do, computed without touching the disk.
#[derive(Debug, PartialEq, Eq)]
pub struct Prune {
    /// The options removed from the file, in the order they are named in it.
    pub removed: Vec<String>,
    /// The file's new contents. Equal to the input when nothing was removed.
    pub content: String,
}

impl Prune {
    /// Nothing to write.
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty()
    }
}

/// Removes `stale` from one options file's text.
///
/// `stale` is the `removed` half of a `Drift::Changed`, so the caller has
/// already decided these options are gone from the tree. Only the lines naming
/// them change; `_FILE_COMPLETE_OPTIONS_LIST` loses those names and keeps the
/// rest in its original order.
pub fn prune_content(content: &str, stale: &[String]) -> Prune {
    let stale: BTreeSet<&str> = stale.iter().map(String::as_str).collect();
    if stale.is_empty() {
        return Prune {
            removed: Vec::new(),
            content: content.to_string(),
        };
    }

    let mut removed: Vec<String> = Vec::new();
    let mut out = String::with_capacity(content.len());
    // A file with no trailing newline must not grow one, so the separator is
    // written before each line after the first rather than after every line.
    let ends_with_newline = content.ends_with('\n');
    let mut lines = content.lines().peekable();
    let mut first = true;
    while let Some(line) = lines.next() {
        let _ = &lines;
        let trimmed = line.trim();
        let mut keep = Some(line.to_string());

        if let Some(name) = option_line_name(trimmed) {
            if stale.contains(name) {
                note(&mut removed, name);
                keep = None;
            }
        } else if let Some((prefix, names, suffix)) = complete_list_parts(line) {
            let kept: Vec<&str> = names
                .split_whitespace()
                .filter(|n| {
                    if stale.contains(n) {
                        note(&mut removed, n);
                        false
                    } else {
                        true
                    }
                })
                .collect();
            keep = Some(format!("{prefix}{}{suffix}", kept.join(" ")));
        }

        if let Some(text) = keep {
            if !first {
                out.push('\n');
            }
            out.push_str(&text);
            first = false;
        }
    }
    if ends_with_newline && !out.is_empty() {
        out.push('\n');
    }
    Prune {
        removed,
        content: out,
    }
}

fn note(removed: &mut Vec<String>, name: &str) {
    if !removed.iter().any(|n| n == name) {
        removed.push(name.to_string());
    }
}

/// The option a `OPTIONS_FILE_SET+=`, `OPTIONS_FILE_UNSET+=`, `WITH_` or
/// `WITHOUT_` line names, if it is one of those.
fn option_line_name(trimmed: &str) -> Option<&str> {
    for prefix in ["OPTIONS_FILE_SET", "OPTIONS_FILE_UNSET"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim_start();
            let rest = rest.strip_prefix("+=").or_else(|| rest.strip_prefix('='))?;
            let name = rest.trim();
            return if name.is_empty() { None } else { Some(name) };
        }
    }
    // The legacy forms bgone's reader also understands.
    for prefix in ["WITHOUT_", "WITH_"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let name = rest.split('=').next()?.trim();
            return if name.is_empty() { None } else { Some(name) };
        }
    }
    None
}

/// Splits a `_FILE_COMPLETE_OPTIONS_LIST` line into what comes before the
/// values, the values, and what comes after — so the assignment operator and
/// any spacing the file used are preserved exactly.
fn complete_list_parts(line: &str) -> Option<(&str, &str, &str)> {
    let key = "_FILE_COMPLETE_OPTIONS_LIST";
    let at = line.find(key)?;
    if line[..at].trim_start().starts_with('#') {
        return None;
    }
    let after_key = at + key.len();
    let rest = &line[after_key..];
    let eq = rest.find('=')?;
    // Nothing but whitespace or `+` may sit between the key and the `=`, or
    // this is some other variable whose name merely starts the same way.
    if !rest[..eq].chars().all(|c| c.is_whitespace() || c == '+') {
        return None;
    }
    let values_start = after_key + eq + 1;
    let values = &line[values_start..];
    let lead = values.len() - values.trim_start().len();
    Some((&line[..values_start + lead], values.trim(), ""))
}

/// What pruning did, or would do, to one port.
#[derive(Debug)]
pub struct PortPrune {
    pub origin: String,
    /// Options removed, empty when there was nothing to remove.
    pub removed: Vec<String>,
    /// Options the tree defines that the file lacks. NOT touched: a new option
    /// is a decision. Reported so a run that pruned everything it could still
    /// says what it left behind.
    pub left_new: Vec<String>,
    /// True when the file was written (false under `-n`, or with nothing to do).
    pub written: bool,
}

impl PortPrune {
    /// One line per port, or None for a port with nothing to say. The shape
    /// mirrors `check`'s, origin first, so the two read alike.
    pub fn line(&self) -> Option<String> {
        if self.removed.is_empty() && self.left_new.is_empty() {
            return None;
        }
        let mut s = self.origin.clone();
        if !self.removed.is_empty() {
            s.push_str(if self.written {
                " pruned: "
            } else {
                " would prune: "
            });
            s.push_str(&self.removed.join(" "));
        }
        if !self.left_new.is_empty() {
            s.push_str(" left new: ");
            s.push_str(&self.left_new.join(" "));
        }
        Some(s)
    }
}

/// Prunes every port in the graph whose saved file records options the tree no
/// longer defines.
///
/// `dry` computes and reports without writing. A port whose only drift is
/// `new` is reported and its file is not opened for writing at all.
pub fn prune_graph(
    graph: &crate::graph::DependencyGraph,
    options_dir: &std::path::Path,
    dry: bool,
) -> anyhow::Result<Vec<PortPrune>> {
    use crate::check::{diff_port, Drift};
    use crate::reader::OptionsFile;
    use anyhow::Context;

    let mut out = Vec::new();
    for port in graph.ports.iter().filter(|p| graph.is_live(&p.origin)) {
        let defined: Vec<(String, bool)> = port
            .options
            .iter()
            .map(|&id| {
                let opt = &graph.option_nodes[id];
                (opt.name.clone(), opt.default_on)
            })
            .collect();
        let saved = OptionsFile::read(options_dir, &port.origin)?;
        let (stale, left_new) = match diff_port(port.resolved, &defined, saved.as_ref()) {
            Drift::Changed { new, removed } => {
                (removed, new.into_iter().map(|(n, _)| n).collect::<Vec<_>>())
            }
            // Unconfigured, unreadable and unparseable are all states with
            // nothing to remove. Pruning is not the command that fixes them.
            _ => (Vec::new(), Vec::new()),
        };
        if stale.is_empty() {
            if !left_new.is_empty() {
                out.push(PortPrune {
                    origin: port.origin.clone(),
                    removed: Vec::new(),
                    left_new,
                    written: false,
                });
            }
            continue;
        }

        let path = options_dir
            .join(port.origin.replacen('/', "_", 1))
            .join("options");
        let before = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let result = prune_content(&before, &stale);
        let mut written = false;
        if !dry && result.content != before {
            // Written through a temporary file in the same directory and
            // renamed, so a file is never left half-rewritten: poudriere may
            // read these at any moment.
            let tmp = path.with_extension("bgone-new");
            std::fs::write(&tmp, &result.content)
                .with_context(|| format!("writing {}", tmp.display()))?;
            std::fs::rename(&tmp, &path)
                .with_context(|| format!("replacing {}", path.display()))?;
            written = true;
        }
        out.push(PortPrune {
            origin: port.origin.clone(),
            removed: result.removed,
            left_new,
            written,
        });
    }
    out.sort_by(|a, b| a.origin.cmp(&b.origin));
    Ok(out)
}

/// How a prune run ended, for the closing line and the exit code.
pub struct Summary {
    pub ports: usize,
    pub pruned: usize,
    pub options: usize,
    pub left_new: usize,
    pub dry: bool,
}

impl Summary {
    pub fn of(reports: &[PortPrune], ports: usize, dry: bool) -> Self {
        Summary {
            ports,
            pruned: reports.iter().filter(|r| !r.removed.is_empty()).count(),
            options: reports.iter().map(|r| r.removed.len()).sum(),
            left_new: reports.iter().filter(|r| !r.left_new.is_empty()).count(),
            dry,
        }
    }

    /// 0 when there was nothing left to act on, 1 when a port still carries a
    /// new option a person has to answer, or when a dry run found work.
    pub fn exit_code(&self) -> u8 {
        if self.left_new > 0 || (self.dry && self.pruned > 0) {
            1
        } else {
            0
        }
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} port(s) checked: {} {} ({} option(s) gone), {} with a new option left to answer",
            self.ports,
            self.pruned,
            if self.dry {
                "would be pruned"
            } else {
                "pruned"
            },
            self.options,
            self.left_new
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(content: &str, stale: &[&str]) -> Prune {
        prune_content(
            content,
            &stale.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    /// The case issue 6 was filed for: one option gone from the tree, one kept.
    /// The kept option's line and value survive, the header survives, and the
    /// complete list loses only the stale name.
    #[test]
    fn removes_the_stale_option_and_nothing_else() {
        let before = "# This file is auto-generated by bgone.\n\
                      # Options for curl-8.23.0_1\n\
                      _OPTIONS_READ=curl-8.23.0_1\n\
                      _FILE_COMPLETE_OPTIONS_LIST=HTTP2 NTLM ZSTD\n\
                      OPTIONS_FILE_SET+=HTTP2\n\
                      OPTIONS_FILE_SET+=NTLM\n\
                      OPTIONS_FILE_UNSET+=ZSTD\n";
        let out = p(before, &["NTLM"]);
        assert_eq!(out.removed, vec!["NTLM".to_string()]);
        assert_eq!(
            out.content,
            "# This file is auto-generated by bgone.\n\
             # Options for curl-8.23.0_1\n\
             _OPTIONS_READ=curl-8.23.0_1\n\
             _FILE_COMPLETE_OPTIONS_LIST=HTTP2 ZSTD\n\
             OPTIONS_FILE_SET+=HTTP2\n\
             OPTIONS_FILE_UNSET+=ZSTD\n"
        );
    }

    /// The header is the thing issue 5 was about. Pruning must not touch it,
    /// even when the version it names is older than the tree's.
    #[test]
    fn leaves_the_options_read_header_alone() {
        let before = "# Options for nginx-0.0.1\n_OPTIONS_READ=nginx-0.0.1\n\
                      _FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=A\nOPTIONS_FILE_SET+=B\n";
        let out = p(before, &["B"]);
        assert!(out.content.contains("_OPTIONS_READ=nginx-0.0.1"));
        assert!(out.content.contains("# Options for nginx-0.0.1"));
    }

    /// Nothing stale means the file is returned byte-identical, which is what
    /// makes a no-op run safe to put in a pre-flight.
    #[test]
    fn nothing_stale_is_byte_identical() {
        let before = "_FILE_COMPLETE_OPTIONS_LIST=A\nOPTIONS_FILE_SET+=A\n";
        let out = p(before, &[]);
        assert!(out.is_empty());
        assert_eq!(out.content, before);
        let out = p(before, &["NOT_PRESENT"]);
        assert!(out.is_empty());
        assert_eq!(out.content, before);
    }

    /// Removing every option leaves the list header present and empty, which is
    /// what the framework writes for a port that defines nothing — not a file
    /// with no list, which `records_nothing` would read as unparseable.
    #[test]
    fn removing_everything_leaves_an_empty_list_not_a_missing_one() {
        let before =
            "_FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=A\nOPTIONS_FILE_UNSET+=B\n";
        let out = p(before, &["A", "B"]);
        assert_eq!(out.removed, vec!["A".to_string(), "B".to_string()]);
        assert_eq!(out.content, "_FILE_COMPLETE_OPTIONS_LIST=\n");
    }

    /// The legacy spellings bgone's reader accepts are pruned too, or a file
    /// written before the framework's format would keep its stale lines while
    /// `check` went on reporting them.
    #[test]
    fn the_legacy_with_and_without_forms_are_pruned() {
        let before = "WITH_A=true\nWITHOUT_B=true\nWITH_C=true\n";
        let out = p(before, &["B"]);
        assert_eq!(out.removed, vec!["B".to_string()]);
        assert_eq!(out.content, "WITH_A=true\nWITH_C=true\n");
    }

    /// A file's own spacing and assignment operator are the user's, not ours.
    #[test]
    fn spacing_and_the_operator_survive() {
        let before = "_FILE_COMPLETE_OPTIONS_LIST+=\tA B C\nOPTIONS_FILE_SET+=\tB\n";
        let out = p(before, &["B"]);
        assert_eq!(out.content, "_FILE_COMPLETE_OPTIONS_LIST+=\tA C\n");
    }

    /// A file with no trailing newline must not grow one: an options file is
    /// compared byte for byte by the suite and by whoever reviews the diff.
    #[test]
    fn a_missing_trailing_newline_is_not_invented() {
        let before = "_FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=A\nOPTIONS_FILE_SET+=B";
        let out = p(before, &["B"]);
        assert_eq!(
            out.content,
            "_FILE_COMPLETE_OPTIONS_LIST=A\nOPTIONS_FILE_SET+=A"
        );
    }

    /// A comment that merely mentions the variable is not the assignment.
    #[test]
    fn a_commented_list_is_not_rewritten() {
        let before = "# _FILE_COMPLETE_OPTIONS_LIST=A B\n_FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=B\n";
        let out = p(before, &["B"]);
        assert_eq!(
            out.content,
            "# _FILE_COMPLETE_OPTIONS_LIST=A B\n_FILE_COMPLETE_OPTIONS_LIST=A\n"
        );
    }

    /// A variable whose name merely starts the same way is left alone.
    #[test]
    fn a_similarly_named_variable_is_not_the_list() {
        let before = "_FILE_COMPLETE_OPTIONS_LIST_EXTRA=B\n_FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=B\n";
        let out = p(before, &["B"]);
        assert!(out
            .content
            .starts_with("_FILE_COMPLETE_OPTIONS_LIST_EXTRA=B\n"));
        assert!(out.content.contains("_FILE_COMPLETE_OPTIONS_LIST=A\n"));
    }

    /// One option named on both a SET line and in the list is reported once.
    #[test]
    fn a_doubly_named_option_is_reported_once() {
        let before = "_FILE_COMPLETE_OPTIONS_LIST=A B\nOPTIONS_FILE_SET+=B\n";
        let out = p(before, &["B"]);
        assert_eq!(out.removed, vec!["B".to_string()]);
    }
}
