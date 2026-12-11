use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Reads `path`, treating a missing file as empty and any other failure as the
/// error it is. Absence is normal — a fresh system has nothing saved — but an
/// unreadable file is not: loading defaults in its place would have the next
/// save overwrite the user's real choices with them.
fn read_or_absent(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Strips the assignment operator following a variable name, leaving the
/// whitespace-separated values. Returns `None` when what follows the name is
/// not an assignment, so that `OPTIONS_SET_FORCE=...` is not mistaken for
/// `OPTIONS_SET`.
fn assignment_values(rest: &str) -> Option<&str> {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    if !trimmed.starts_with(['=', '+', ':', '?']) {
        return None;
    }
    Some(trimmed.trim_start_matches(['=', '+', ':', '?', ' ', '\t']))
}

/// One port's saved options file, as `make config`, `poudriere options` and
/// bgone's exporter write it.
///
/// `_FILE_COMPLETE_OPTIONS_LIST` is what the port defined when the file was
/// written; `OPTIONS_FILE_SET`/`OPTIONS_FILE_UNSET` are what the user picked.
/// Kept apart because they answer different questions: the states are what a
/// session loads, the list is what `check` compares the tree against.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OptionsFile {
    /// The `_FILE_COMPLETE_OPTIONS_LIST` header, when the file carries one.
    /// Files written by hand or by bgone before it emitted the framework's
    /// format have none.
    pub complete_list: Option<Vec<String>>,
    /// Option name -> enabled, from the SET/UNSET lines and the legacy
    /// `WITH_`/`WITHOUT_` forms. Ordered so a diff over it is stable.
    pub states: BTreeMap<String, bool>,
}

impl OptionsFile {
    /// Parses the contents of one options file. Lenient the way make is: a
    /// line that is none of the known assignments is ignored.
    pub fn parse(content: &str) -> Self {
        let mut file = OptionsFile::default();
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if let Some(list) = line
                .strip_prefix("_FILE_COMPLETE_OPTIONS_LIST")
                .and_then(assignment_values)
            {
                file.complete_list = Some(list.split_whitespace().map(String::from).collect());
            // The format `make config` and poudriere write. Values are
            // one-per-line in practice, but `OPTIONS_FILE_SET+= FOO BAR` is
            // equally valid make, so split on whitespace.
            } else if let Some(clean) = line
                .strip_prefix("OPTIONS_FILE_SET")
                .and_then(assignment_values)
            {
                for opt in clean.split_whitespace() {
                    file.states.insert(opt.to_string(), true);
                }
            } else if let Some(clean) = line
                .strip_prefix("OPTIONS_FILE_UNSET")
                .and_then(assignment_values)
            {
                for opt in clean.split_whitespace() {
                    file.states.insert(opt.to_string(), false);
                }
            // Files written by bgone before it emitted the format above. The
            // ports framework never honoured these, but they still record what
            // the user picked.
            } else if let Some(opt) = line
                .strip_prefix("WITH_")
                .and_then(|s| s.strip_suffix("=true"))
            {
                file.states.insert(opt.trim().to_string(), true);
            } else if let Some(opt) = line
                .strip_prefix("WITHOUT_")
                .and_then(|s| s.strip_suffix("=true"))
            {
                file.states.insert(opt.trim().to_string(), false);
            }
        }
        file
    }

    /// Reads the options file for `origin` under `options_dir`, at the path
    /// the framework uses: `<options_dir>/<category>_<port>/options`. `None`
    /// when there is no such file; an error when there is one that cannot be
    /// read.
    pub fn read(options_dir: &Path, origin: &str) -> Result<Option<Self>> {
        let path = options_dir
            .join(origin.replacen('/', "_", 1))
            .join("options");
        Ok(read_or_absent(&path)?.map(|content| Self::parse(&content)))
    }

    /// True when the file names no option at all — nothing to compare, and
    /// nothing a session could load. An empty `_FILE_COMPLETE_OPTIONS_LIST=`
    /// is not this: it records that the port defined nothing.
    pub fn records_nothing(&self) -> bool {
        self.complete_list.is_none() && self.states.is_empty()
    }

    /// The options the file records the port as defining: the complete list
    /// when it carries one, else the names it sets or unsets — which is the
    /// set `bsd.options.mk` subtracts from `COMPLETE_OPTIONS_LIST` to decide
    /// what is new, and so the right fallback for a file without the header.
    pub fn recorded_options(&self) -> BTreeSet<String> {
        match &self.complete_list {
            Some(list) => list.iter().cloned().collect(),
            None => self.states.keys().cloned().collect(),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct SystemOptions {
    /// Port origin (e.g. "www/apache24") -> (option_name -> enabled)
    pub port_overrides: HashMap<String, HashMap<String, bool>>,
    /// Global option_name -> enabled
    pub global_overrides: HashMap<String, bool>,
}

impl SystemOptions {
    /// Reads the system's saved option state: `make.conf` overrides, then the
    /// per-port options files.
    ///
    /// A path that does not exist is an empty state. A path that exists but
    /// cannot be read is an error rather than an empty state: the choices are
    /// there and unknown, and a session loaded at defaults in their place
    /// would overwrite them on its first save.
    pub fn load(options_dir: &Path, make_conf: Option<&Path>) -> Result<Self> {
        let mut sys_opts = SystemOptions::default();

        // 1. Read global make.conf overrides if provided
        if let Some(m_path) = make_conf {
            if let Some(content) = read_or_absent(m_path)? {
                for line in content.lines() {
                    let line = line.trim();
                    if line.starts_with('#') || line.is_empty() {
                        continue;
                    }
                    if let Some(clean) =
                        line.strip_prefix("OPTIONS_SET").and_then(assignment_values)
                    {
                        for opt in clean.split_whitespace() {
                            sys_opts.global_overrides.insert(opt.to_string(), true);
                        }
                    } else if let Some(clean) = line
                        .strip_prefix("OPTIONS_UNSET")
                        .and_then(assignment_values)
                    {
                        for opt in clean.split_whitespace() {
                            sys_opts.global_overrides.insert(opt.to_string(), false);
                        }
                    }
                }
            }
        }

        // 2. Read per-port /var/db/ports/<cat>_<port>/options
        let entries = match fs::read_dir(options_dir) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "could not read the options directory {}",
                        options_dir.display()
                    )
                })
            }
        };
        if let Some(entries) = entries {
            for entry in entries {
                let entry =
                    entry.with_context(|| format!("could not list {}", options_dir.display()))?;
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let folder_name = match path.file_name().and_then(|s| s.to_str()) {
                    Some(f) => f,
                    None => continue,
                };

                // Split "www_apache24" into "www/apache24"
                let origin = match folder_name.find('_') {
                    Some(idx) => format!("{}/{}", &folder_name[..idx], &folder_name[idx + 1..]),
                    None => continue,
                };

                let opts_file = path.join("options");
                if let Some(content) = read_or_absent(&opts_file)? {
                    let parsed = OptionsFile::parse(&content);
                    if !parsed.states.is_empty() {
                        sys_opts
                            .port_overrides
                            .insert(origin, parsed.states.into_iter().collect());
                    }
                }
            }
        }

        Ok(sys_opts)
    }

    pub fn get_state(&self, origin: &str, opt_name: &str, default_state: bool) -> bool {
        // Per-port override > Global override > Makefile default
        if let Some(opts) = self.port_overrides.get(origin) {
            if let Some(&state) = opts.get(opt_name) {
                return state;
            }
        }
        if let Some(&state) = self.global_overrides.get(opt_name) {
            return state;
        }
        default_state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header and the two lists are read apart, in either assignment
    /// spelling, with several names to a line; an empty header is an empty
    /// list and not a missing one.
    #[test]
    fn an_options_file_parses_into_its_header_and_its_states() {
        let file = OptionsFile::parse(
            "# Options for nginx-1.24.0\n\
             _OPTIONS_READ=nginx-1.24.0\n\
             _FILE_COMPLETE_OPTIONS_LIST=DOCS HTTP2 SSL\n\
             OPTIONS_FILE_SET+=HTTP2\n\
             OPTIONS_FILE_SET+= DOCS SSL\n\
             OPTIONS_FILE_UNSET+=DOCS\n",
        );
        assert_eq!(
            file.complete_list.as_deref(),
            Some(&["DOCS".to_string(), "HTTP2".to_string(), "SSL".to_string()][..])
        );
        assert_eq!(
            file.states
                .iter()
                .map(|(k, v)| (k.as_str(), *v))
                .collect::<Vec<_>>(),
            [("DOCS", false), ("HTTP2", true), ("SSL", true)]
        );
        assert!(!file.records_nothing());
        assert_eq!(
            file.recorded_options().into_iter().collect::<Vec<_>>(),
            ["DOCS", "HTTP2", "SSL"]
        );

        let empty = OptionsFile::parse("_FILE_COMPLETE_OPTIONS_LIST=\n");
        assert_eq!(empty.complete_list, Some(vec![]));
        assert!(!empty.records_nothing());
        assert!(empty.recorded_options().is_empty());

        let nothing = OptionsFile::parse("# nothing here\n_OPTIONS_READ=x-1.0\n");
        assert!(nothing.records_nothing());
    }

    /// A file is looked for where the framework keeps it, and its absence is
    /// `None` rather than an error.
    #[test]
    fn an_options_file_is_read_from_the_frameworks_path() {
        let dir = std::env::temp_dir().join(format!("bgone_reader_read_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("www_nginx")).unwrap();
        fs::write(
            dir.join("www_nginx").join("options"),
            "_FILE_COMPLETE_OPTIONS_LIST=DOCS\nOPTIONS_FILE_UNSET+=DOCS\n",
        )
        .unwrap();

        let file = OptionsFile::read(&dir, "www/nginx").unwrap().unwrap();
        assert_eq!(file.complete_list, Some(vec!["DOCS".to_string()]));
        assert!(OptionsFile::read(&dir, "www/apache24").unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
