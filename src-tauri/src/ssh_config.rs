//! Host aliases from the user's OpenSSH config, offered as suggestions when
//! adding a remote host. Passing an alias straight to `ssh` lets OpenSSH
//! apply its own HostName/User/Port/IdentityFile, so we only need enough
//! detail here to label the suggestion.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConfigHost {
    /// The `Host` pattern, usable as-is as an ssh destination.
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub identity_file: Option<String>,
}

/// OpenSSH caps Include nesting at 16 too.
const MAX_INCLUDE_DEPTH: usize = 16;

/// Concrete (non-wildcard) hosts from `~/.ssh/config`, in file order.
pub fn load(home: &Path) -> Vec<SshConfigHost> {
    let ssh_dir = home.join(".ssh");
    let mut out = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    parse_file(&ssh_dir.join("config"), home, &ssh_dir, 0, &mut out, &mut current);
    out
}

fn parse_file(
    path: &Path,
    home: &Path,
    ssh_dir: &Path,
    depth: usize,
    out: &mut Vec<SshConfigHost>,
    current: &mut Vec<usize>,
) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    parse_str(&text, home, ssh_dir, depth, out, current);
}

/// `current` holds the indices in `out` the active `Host` block applies to
/// (empty outside a block, or inside a `Match` / wildcard-only block).
fn parse_str(
    text: &str,
    home: &Path,
    ssh_dir: &Path,
    depth: usize,
    out: &mut Vec<SshConfigHost>,
    current: &mut Vec<usize>,
) {
    for line in text.lines() {
        let Some((key, args)) = split_line(line) else { continue };
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                current.clear();
                for pattern in args {
                    if pattern.contains(['*', '?', '!', '%']) {
                        continue;
                    }
                    let idx = match out.iter().position(|h| h.alias == pattern) {
                        Some(i) => i,
                        None => {
                            out.push(SshConfigHost { alias: pattern, ..Default::default() });
                            out.len() - 1
                        }
                    };
                    current.push(idx);
                }
            }
            "match" => current.clear(),
            "include" => {
                if depth >= MAX_INCLUDE_DEPTH {
                    continue;
                }
                for pattern in args {
                    for file in expand_include(&pattern, home, ssh_dir) {
                        parse_file(&file, home, ssh_dir, depth + 1, out, current);
                    }
                }
            }
            k @ ("hostname" | "user" | "port" | "identityfile") => {
                let Some(value) = args.into_iter().next() else { continue };
                for &i in current.iter() {
                    let h = &mut out[i];
                    // First obtained value wins, as in ssh.
                    let slot = match k {
                        "hostname" => &mut h.host_name,
                        "user" => &mut h.user,
                        "port" => &mut h.port,
                        _ => &mut h.identity_file,
                    };
                    if slot.is_none() {
                        *slot = Some(value.clone());
                    }
                }
            }
            _ => {}
        }
    }
}

/// `Keyword args…` or `Keyword=args…`, with `#` comments and quoted args.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let split = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = line[..split].to_string();
    let rest = line[split..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_arg = false;
    for c in rest.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_arg = true;
            }
            '#' if !in_quotes && !has_arg => break,
            c if c.is_whitespace() && !in_quotes => {
                if has_arg {
                    args.push(std::mem::take(&mut cur));
                    has_arg = false;
                }
            }
            c => {
                cur.push(c);
                has_arg = true;
            }
        }
    }
    if has_arg {
        args.push(cur);
    }
    Some((key, args))
}

/// Resolve an Include argument: `~` expands to home, relative paths are
/// under ~/.ssh, and `*`/`?` are allowed in the last path component.
fn expand_include(pattern: &str, home: &Path, ssh_dir: &Path) -> Vec<PathBuf> {
    let path = if let Some(rest) = pattern.strip_prefix("~/") {
        home.join(rest)
    } else if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        ssh_dir.join(pattern)
    };
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return vec![] };
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let Some(dir) = path.parent() else { return vec![] };
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_str().is_some_and(|n| wildcard_match(name, n)))
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort(); // glob(3) order, like ssh
    files
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| go(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<SshConfigHost> {
        let mut out = Vec::new();
        let home = Path::new("/nonexistent");
        parse_str(text, home, &home.join(".ssh"), 0, &mut out, &mut Vec::new());
        out
    }

    #[test]
    fn concrete_hosts_with_details() {
        let hosts = parse(
            "# comment\n\
             Host *\n  User everyone\n\
             Host box nas\n  HostName 10.0.0.2\n  User=me\n  Port 2222 # trailing\n\
             \tIdentityFile \"~/.ssh/my key\"\n\
             Host *.internal !bad\n  User x\n\
             Match host foo\n  User nope\n",
        );
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "box");
        assert_eq!(hosts[1].alias, "nas");
        assert_eq!(hosts[0].host_name.as_deref(), Some("10.0.0.2"));
        assert_eq!(hosts[1].user.as_deref(), Some("me"));
        assert_eq!(hosts[0].port.as_deref(), Some("2222"));
        assert_eq!(hosts[0].identity_file.as_deref(), Some("~/.ssh/my key"));
    }

    #[test]
    fn first_value_wins_and_duplicates_merge() {
        let hosts = parse("Host a\n User one\n User two\nHost a\n User three\n HostName h\n");
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].user.as_deref(), Some("one"));
        assert_eq!(hosts[0].host_name.as_deref(), Some("h"));
    }

    #[test]
    fn match_block_does_not_leak_into_previous_host() {
        let hosts = parse("Host a\nMatch all\n User nope\n");
        assert_eq!(hosts[0].user, None);
    }

    #[test]
    fn includes_are_followed() {
        let dir = std::env::temp_dir().join(format!("ssh-config-test-{}", std::process::id()));
        let ssh = dir.join(".ssh");
        std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
        std::fs::write(ssh.join("config"), "Include conf.d/*.conf\nHost main\n").unwrap();
        std::fs::write(ssh.join("conf.d/b.conf"), "Host bee\n User b\n").unwrap();
        std::fs::write(ssh.join("conf.d/a.conf"), "Host ay\n").unwrap();
        std::fs::write(ssh.join("conf.d/skip.txt"), "Host skipped\n").unwrap();
        let aliases: Vec<String> = load(&dir).into_iter().map(|h| h.alias).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(aliases, ["ay", "bee", "main"]);
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*.conf", "a.conf"));
        assert!(wildcard_match("h?st", "host"));
        assert!(!wildcard_match("*.conf", "a.txt"));
    }
}
