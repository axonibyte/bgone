//! Compares what the tree defines now with what the saved options files record.
//!
//! `bgone check` is the configure run with the interface taken off: the same
//! resolution, the same closure, and then, instead of a list to pick from, one
//! line per port whose saved file no longer matches the port. It decides
//! nothing and writes nothing. Its use is the morning before a `poudriere
//! bulk`: a port whose option set changed is a port `bulk` will stop and ask
//! about, and this names them while there is still time to answer.
//!
//! The comparison is against `_FILE_COMPLETE_OPTIONS_LIST`, the header `make
//! config` and the exporter both write as the record of what the port defined
//! at the time. A file without the header falls back to the names it sets or
//! unsets — the set `bsd.options.mk` itself subtracts from
//! `COMPLETE_OPTIONS_LIST` to decide what is new.

use crate::graph::DependencyGraph;
use crate::reader::OptionsFile;
use anyhow::Result;
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

/// How one port's saved file compares with the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drift {
    /// The file records exactly the options the tree defines — or the port
    /// defines none and has no file, which is the same nothing.
    None,
    /// `make` could not evaluate the port, so its options are unknown and the
    /// comparison cannot be made. Not "no drift": drift-unknown.
    Unreadable,
    /// The port defines options and nothing is saved for it. `bulk` will stop
    /// and ask about every one.
    Unconfigured,
    /// There is a saved file, but it names no option at all, so it records
    /// nothing to compare against.
    Unparseable,
    /// The tree and the file disagree. `new` carries the maintainer's default
    /// for each option the file has never heard of; `removed` names what the
    /// file still records and the tree no longer defines. A rename is one of
    /// each.
    Changed {
        new: Vec<(String, bool)>,
        removed: Vec<String>,
    },
}

/// One port's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDrift {
    pub origin: String,
    pub drift: Drift,
}

/// Compares one port, as the tree evaluates it, with its saved file.
///
/// `resolved` is whether `make` could read the port at all; `defined` is every
/// option it defines with the maintainer's default; `saved` is the file, or
/// `None` when there is none. Pure, so the whole table of outcomes is testable
/// without a tree.
pub fn diff_port(resolved: bool, defined: &[(String, bool)], saved: Option<&OptionsFile>) -> Drift {
    if !resolved {
        return Drift::Unreadable;
    }

    let saved = match saved {
        None if defined.is_empty() => return Drift::None,
        None => return Drift::Unconfigured,
        Some(file) if file.records_nothing() => return Drift::Unparseable,
        Some(file) => file,
    };

    let recorded = saved.recorded_options();
    let current: BTreeSet<&str> = defined.iter().map(|(name, _)| name.as_str()).collect();

    // Sorted by name on both sides, so the line reads the same whatever order
    // the Makefile or the file listed them in.
    let mut new: Vec<(String, bool)> = defined
        .iter()
        .filter(|(name, _)| !recorded.contains(name))
        .cloned()
        .collect();
    new.sort();
    let removed: Vec<String> = recorded
        .into_iter()
        .filter(|name| !current.contains(name.as_str()))
        .collect();

    if new.is_empty() && removed.is_empty() {
        Drift::None
    } else {
        Drift::Changed { new, removed }
    }
}

/// Every port in the build, compared with its saved file, in origin order.
///
/// The build is the graph's live set — exactly the ports the interface would
/// list and the exporter would write — so a port only an option pulls in is
/// checked when that option is on and not otherwise, as `bulk` would have it.
/// A file that exists but cannot be read is an error rather than a verdict,
/// the same as it is for a session.
pub fn check_graph(graph: &DependencyGraph, options_dir: &Path) -> Result<Vec<PortDrift>> {
    let mut reports = Vec::new();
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
        reports.push(PortDrift {
            origin: port.origin.clone(),
            drift: diff_port(port.resolved, &defined, saved.as_ref()),
        });
    }
    // The graph's own order is alphabetical today, but the output is a
    // contract and the sort is where that contract lives.
    reports.sort_by(|a, b| a.origin.cmp(&b.origin));
    Ok(reports)
}

impl PortDrift {
    /// The line this port contributes, or `None` when it has nothing to say.
    ///
    /// Origin first, then the verdict, space-separated, one line, no colour:
    ///
    /// ```text
    /// www/nginx new: HTTP3(off) removed: HTTP2_LEGACY
    /// www/nginx unconfigured
    /// www/nginx unreadable
    /// www/nginx unparseable
    /// ```
    ///
    /// The parenthesised state on a new option is the maintainer's default,
    /// which is what `bulk` would take if it did not stop to ask.
    pub fn line(&self) -> Option<String> {
        let verdict = match &self.drift {
            Drift::None => return None,
            Drift::Unreadable => "unreadable".to_string(),
            Drift::Unconfigured => "unconfigured".to_string(),
            Drift::Unparseable => "unparseable".to_string(),
            Drift::Changed { new, removed } => {
                let mut parts = Vec::new();
                if !new.is_empty() {
                    let listed: Vec<String> = new
                        .iter()
                        .map(|(name, on)| format!("{name}({})", if *on { "on" } else { "off" }))
                        .collect();
                    parts.push(format!("new: {}", listed.join(" ")));
                }
                if !removed.is_empty() {
                    parts.push(format!("removed: {}", removed.join(" ")));
                }
                parts.join(" ")
            }
        };
        Some(format!("{} {verdict}", self.origin))
    }
}

/// The counts the closing line reports, and what the exit status turns on.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    pub checked: usize,
    pub changed: usize,
    pub unconfigured: usize,
    pub unreadable: usize,
    pub unparseable: usize,
}

impl Summary {
    pub fn of(reports: &[PortDrift]) -> Self {
        let mut summary = Summary {
            checked: reports.len(),
            ..Summary::default()
        };
        for report in reports {
            match report.drift {
                Drift::None => {}
                Drift::Unreadable => summary.unreadable += 1,
                Drift::Unconfigured => summary.unconfigured += 1,
                Drift::Unparseable => summary.unparseable += 1,
                Drift::Changed { .. } => summary.changed += 1,
            }
        }
        summary
    }

    /// How many ports had a line printed for them — every one of which is a
    /// reason not to start the build unattended.
    pub fn drifted(&self) -> usize {
        self.changed + self.unconfigured + self.unreadable + self.unparseable
    }

    /// The process exit status: 0 when nothing was printed, 1 when anything
    /// was. Errors are the caller's, and exit 2.
    pub fn exit_code(&self) -> u8 {
        u8::from(self.drifted() > 0)
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} port(s) checked: {} changed, {} unconfigured, {} unreadable, {} unparseable",
            self.checked, self.changed, self.unconfigured, self.unreadable, self.unparseable
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::SystemOptions;
    use crate::resolve::{OptionFacts, PortFacts};

    fn defined(options: &[(&str, bool)]) -> Vec<(String, bool)> {
        options
            .iter()
            .map(|(name, on)| (name.to_string(), *on))
            .collect()
    }

    /// A file as the exporter or `make config` writes it: every option in the
    /// header and in one of the two lists.
    fn saved(set: &[&str], unset: &[&str]) -> OptionsFile {
        let mut content = String::from("_OPTIONS_READ=x-1.0\n");
        let mut all: Vec<&str> = set.iter().chain(unset).copied().collect();
        all.sort();
        content.push_str(&format!("_FILE_COMPLETE_OPTIONS_LIST={}\n", all.join(" ")));
        for name in set {
            content.push_str(&format!("OPTIONS_FILE_SET+={name}\n"));
        }
        for name in unset {
            content.push_str(&format!("OPTIONS_FILE_UNSET+={name}\n"));
        }
        OptionsFile::parse(&content)
    }

    fn report(origin: &str, drift: Drift) -> PortDrift {
        PortDrift {
            origin: origin.to_string(),
            drift,
        }
    }

    /// The file records exactly what the tree defines: nothing to say,
    /// whichever way the user picked each option.
    #[test]
    fn a_file_matching_the_tree_is_no_drift() {
        let tree = defined(&[("DOCS", true), ("SSL", false)]);
        assert_eq!(
            diff_port(true, &tree, Some(&saved(&["SSL"], &["DOCS"]))),
            Drift::None
        );
        assert_eq!(report("x/app", Drift::None).line(), None);
    }

    /// An option the tree defines that the file has never heard of is new,
    /// and is reported with the maintainer's default — the state `bulk` would
    /// take for it if nobody answered.
    #[test]
    fn a_new_option_is_reported_with_the_trees_default() {
        let tree = defined(&[("DOCS", true), ("HTTP3", false), ("SSL", true)]);
        let drift = diff_port(true, &tree, Some(&saved(&["DOCS", "SSL"], &[])));
        assert_eq!(
            drift,
            Drift::Changed {
                new: vec![("HTTP3".to_string(), false)],
                removed: vec![],
            }
        );
        assert_eq!(
            report("www/nginx", drift).line().as_deref(),
            Some("www/nginx new: HTTP3(off)")
        );

        // The default is the tree's, not the file's: an option defaulting on
        // prints (on), and the two are never confused.
        let tree = defined(&[("DOCS", true), ("HTTP3", true)]);
        let drift = diff_port(true, &tree, Some(&saved(&["DOCS"], &[])));
        assert_eq!(
            report("www/nginx", drift).line().as_deref(),
            Some("www/nginx new: HTTP3(on)")
        );
    }

    /// An option the file still records that the tree no longer defines is
    /// removed. The framework would ignore it silently; the record is stale.
    #[test]
    fn a_removed_option_is_reported_by_name() {
        let tree = defined(&[("DOCS", true)]);
        let drift = diff_port(true, &tree, Some(&saved(&["DOCS"], &["LEGACY"])));
        assert_eq!(
            drift,
            Drift::Changed {
                new: vec![],
                removed: vec!["LEGACY".to_string()],
            }
        );
        assert_eq!(
            report("www/nginx", drift).line().as_deref(),
            Some("www/nginx removed: LEGACY")
        );
    }

    /// A rename is one of each, on one line, new before removed, each list in
    /// name order whatever order the tree and the file had them in.
    #[test]
    fn a_rename_is_one_new_and_one_removed_on_one_line() {
        let tree = defined(&[("ZSTD", false), ("DOCS", true), ("BROTLI", true)]);
        let drift = diff_port(true, &tree, Some(&saved(&["DOCS"], &["GZIP", "BZIP2"])));
        assert_eq!(
            drift,
            Drift::Changed {
                new: vec![("BROTLI".to_string(), true), ("ZSTD".to_string(), false)],
                removed: vec!["BZIP2".to_string(), "GZIP".to_string()],
            }
        );
        assert_eq!(
            report("archivers/x", drift).line().as_deref(),
            Some("archivers/x new: BROTLI(on) ZSTD(off) removed: BZIP2 GZIP")
        );
    }

    /// A port with options and no file is unconfigured — `bulk` would stop
    /// and ask about every one of them.
    #[test]
    fn a_port_with_options_and_no_file_is_unconfigured() {
        let tree = defined(&[("DOCS", true)]);
        assert_eq!(diff_port(true, &tree, None), Drift::Unconfigured);
        assert_eq!(
            report("x/app", Drift::Unconfigured).line().as_deref(),
            Some("x/app unconfigured")
        );
    }

    /// A port that defines nothing and has no file is not drift: there is
    /// nothing to configure and nothing `bulk` would ask.
    #[test]
    fn a_port_with_no_options_and_no_file_is_nothing() {
        assert_eq!(diff_port(true, &[], None), Drift::None);
        // And a file that records it defined nothing agrees with the tree.
        let empty = OptionsFile::parse("_OPTIONS_READ=x-1.0\n_FILE_COMPLETE_OPTIONS_LIST=\n");
        assert_eq!(diff_port(true, &[], Some(&empty)), Drift::None);
    }

    /// A file that names no option at all records nothing to compare against,
    /// and must not read as agreement. An empty header is a different thing
    /// and is covered above.
    #[test]
    fn a_file_that_records_nothing_is_unparseable() {
        let garbage = OptionsFile::parse("# This file is auto-generated by bgone.\nhello world\n");
        let tree = defined(&[("DOCS", true)]);
        assert_eq!(diff_port(true, &tree, Some(&garbage)), Drift::Unparseable);
        assert_eq!(
            report("x/app", Drift::Unparseable).line().as_deref(),
            Some("x/app unparseable")
        );
    }

    /// A port `make` could not read is drift-unknown, reported as such and
    /// counted against the exit status — whatever file it has.
    #[test]
    fn an_unreadable_port_is_reported_not_passed() {
        assert_eq!(diff_port(false, &[], None), Drift::Unreadable);
        assert_eq!(
            diff_port(false, &[], Some(&saved(&["DOCS"], &[]))),
            Drift::Unreadable
        );
        assert_eq!(
            report("x/app", Drift::Unreadable).line().as_deref(),
            Some("x/app unreadable")
        );
        let summary = Summary::of(&[report("x/app", Drift::Unreadable)]);
        assert_eq!(summary.drifted(), 1);
        assert_eq!(summary.exit_code(), 1);
    }

    /// A file without the header — bgone's own pre-framework format, or a
    /// hand-written one — is compared on the names it sets or unsets, which
    /// is the set the framework itself subtracts to find what is new.
    #[test]
    fn a_file_without_the_header_is_compared_on_what_it_sets() {
        let legacy = OptionsFile::parse("WITH_DOCS=true\nWITHOUT_SSL=true\n");
        let tree = defined(&[("DOCS", true), ("SSL", false)]);
        assert_eq!(diff_port(true, &tree, Some(&legacy)), Drift::None);
        let tree = defined(&[("DOCS", true), ("SSL", false), ("ZSTD", false)]);
        assert_eq!(
            diff_port(true, &tree, Some(&legacy)),
            Drift::Changed {
                new: vec![("ZSTD".to_string(), false)],
                removed: vec![],
            }
        );
    }

    /// The record compared against is the header, not the SET/UNSET lines:
    /// a file whose header lacks an option its lists still name reports that
    /// option as new, which is exactly the shape a hand-edited header takes.
    #[test]
    fn the_header_is_the_record_not_the_states() {
        let edited = OptionsFile::parse(
            "_FILE_COMPLETE_OPTIONS_LIST=DOCS\nOPTIONS_FILE_SET+=DOCS\nOPTIONS_FILE_SET+=SSL\n",
        );
        let tree = defined(&[("DOCS", true), ("SSL", true)]);
        assert_eq!(
            diff_port(true, &tree, Some(&edited)),
            Drift::Changed {
                new: vec![("SSL".to_string(), true)],
                removed: vec![],
            }
        );
    }

    /// The summary counts each verdict once, and only a clean run exits 0.
    #[test]
    fn the_summary_counts_every_verdict_and_decides_the_exit_status() {
        let clean = Summary::of(&[report("a/a", Drift::None), report("b/b", Drift::None)]);
        assert_eq!(clean.checked, 2);
        assert_eq!(clean.drifted(), 0);
        assert_eq!(clean.exit_code(), 0);

        let reports = vec![
            report("a/a", Drift::None),
            report("b/b", Drift::Unconfigured),
            report("c/c", Drift::Unparseable),
            report(
                "d/d",
                Drift::Changed {
                    new: vec![("X".to_string(), true)],
                    removed: vec![],
                },
            ),
            report("e/e", Drift::Unreadable),
        ];
        let summary = Summary::of(&reports);
        assert_eq!(
            summary,
            Summary {
                checked: 5,
                changed: 1,
                unconfigured: 1,
                unreadable: 1,
                unparseable: 1,
            }
        );
        assert_eq!(summary.drifted(), 4);
        assert_eq!(summary.exit_code(), 1);
        assert_eq!(
            summary.to_string(),
            "5 port(s) checked: 1 changed, 1 unconfigured, 1 unreadable, 1 unparseable"
        );
    }

    fn facts(origin: &str, options: &[(&str, bool)]) -> PortFacts {
        PortFacts {
            origin: origin.to_string(),
            flavour: None,
            pkgname: format!("{}-1.0", origin.split('/').nth(1).unwrap()),
            pkgbase: String::new(),
            flavours: vec![],
            options: options
                .iter()
                .map(|(name, on)| OptionFacts {
                    name: name.to_string(),
                    description: String::new(),
                    group_type: "DEFINE".to_string(),
                    group_name: String::new(),
                    default_on: *on,
                    implies: vec![],
                    prevents: vec![],
                })
                .collect(),
            deps: vec![],
            unresolved: vec![],
            source_mtime: 1,
        }
    }

    /// Over a graph, every live port is compared with the file at its own
    /// path, and the report is in origin order whatever order the graph holds
    /// its ports in — the output is a contract, and a build set compared
    /// against yesterday's output has to line up.
    #[test]
    fn a_graph_is_checked_port_by_port_in_origin_order() {
        let dir = std::env::temp_dir().join(format!("bgone_check_graph_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("www_nginx")).unwrap();
        std::fs::write(
            dir.join("www_nginx").join("options"),
            "_OPTIONS_READ=nginx-1.0\n_FILE_COMPLETE_OPTIONS_LIST=DOCS\nOPTIONS_FILE_SET+=DOCS\n",
        )
        .unwrap();

        // Added in reverse order, so the graph holds them that way. The last
        // is requested by nothing and depended on by nothing: not in the
        // build, so not checked, whatever its file says.
        let facts = [
            facts("www/nginx", &[("DOCS", true), ("HTTP3", false)]),
            facts("devel/libz", &[]),
            facts("archivers/zstd", &[("LZ4", true)]),
            facts("x/stranded", &[("GONE", true)]),
        ];
        // make.conf turns HTTP3 on for every port, so the graph loads it on;
        // the default reported for it has to stay the maintainer's (off).
        let mut sys_opts = SystemOptions::default();
        sys_opts.global_overrides.insert("HTTP3".to_string(), true);
        let graph = DependencyGraph::from_facts(
            &facts,
            &["www/nginx", "devel/libz", "archivers/zstd"],
            &sys_opts,
        );
        assert_eq!(
            graph
                .ports
                .iter()
                .map(|p| p.origin.as_str())
                .collect::<Vec<_>>(),
            ["www/nginx", "devel/libz", "archivers/zstd", "x/stranded"],
            "the fixture must hold the ports out of order for the sort to be tested"
        );
        assert!(!graph.is_live("x/stranded"));
        assert!(
            graph
                .real_options()
                .any(|o| o.name == "HTTP3" && o.enabled && !o.default_on),
            "the fixture must load HTTP3 on against a default of off"
        );

        let reports = check_graph(&graph, &dir).unwrap();
        assert_eq!(
            reports,
            vec![
                report("archivers/zstd", Drift::Unconfigured),
                report("devel/libz", Drift::None),
                report(
                    "www/nginx",
                    Drift::Changed {
                        new: vec![("HTTP3".to_string(), false)],
                        removed: vec![],
                    }
                ),
            ]
        );
        let lines: Vec<String> = reports.iter().filter_map(PortDrift::line).collect();
        assert_eq!(
            lines,
            ["archivers/zstd unconfigured", "www/nginx new: HTTP3(off)"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
