//! Data-directory ACL helpers shared by `pingwaf setup` and `pingwaf doctor`.
//!
//! `setup` tightens the whole data directory tree to SYSTEM + Administrators +
//! the installing user with `icacls /inheritance:r /grant:r`. **Nothing else
//! writes ACLs**: directories created by the MSI (`CreateFolder`) or by
//! [`crate::win::paths::Layout::ensure_dirs`] — which the service host also
//! calls while running as LocalSystem — keep the permissions inherited from
//! `%ProgramData%`, i.e. `BUILTIN\Users` still has access. Tightening from
//! those paths would lock the installing user out of its own data, so instead
//! `doctor` audits the tree read-only and prints the exact remediation.
//!
//! The audit parses `icacls <path>` output. That output is localized, so the
//! parser only ever matches ASCII well-known account names and raw SIDs; a
//! trustee it cannot classify (a mojibake or localized name that is not one of
//! the known aliases) is reported as "unparsed" and treated as inconclusive
//! rather than as clean.

use std::path::{Path, PathBuf};

use crate::win::util::run_hidden;

/// Permission spec for a single file.
pub const FILE_SUFFIX: &str = ":F";
/// Permission spec for a directory: object + container inherit, so every file
/// created later inside it inherits the same protection. A plain `:F` on a
/// directory would leave new files without the Administrators entry.
pub const DIR_SUFFIX: &str = ":(OI)(CI)F";

/// Well-known SIDs, used instead of localized account names.
const SID_SYSTEM: &str = "*S-1-5-18";
const SID_ADMINISTRATORS: &str = "*S-1-5-32-544";

/// SIDs of principals that must not keep access to the data directory tree:
/// Everyone, Authenticated Users, BUILTIN\Users and BUILTIN\Guests.
const BROAD_SIDS: [&str; 4] =
    ["S-1-1-0", "S-1-5-11", "S-1-5-32-545", "S-1-5-32-546"];

/// Account names (the part after the last `\`) of the same broad principals.
/// The English names are what `icacls` prints on every locale observed so far;
/// the Chinese aliases cover localized builds. Any other non-ASCII name cannot
/// be classified and is reported as unparsed.
const BROAD_NAMES: [&str; 8] = [
    "everyone",
    "users",
    "guests",
    "authenticated users",
    "所有人",
    "用户",
    "来宾",
    "已验证的用户",
];

/// ACL entries granted to SYSTEM, Administrators and — when it is not already
/// covered — the current user. `suffix` is the permission spec (`:F` for a
/// file, `:(OI)(CI)F` for a directory).
pub fn grant_entries_with(user: &str, suffix: &str) -> Vec<String> {
    let mut entries = vec![
        format!("{SID_SYSTEM}{suffix}"),
        format!("{SID_ADMINISTRATORS}{suffix}"),
    ];
    let user = user.trim();
    if !user.is_empty() && !user.contains('*') && !user.contains('?') {
        entries.push(format!("{user}{suffix}"));
    }
    entries
}

/// Entries for a single file (`:F`).
pub fn file_grant_entries(user: &str) -> Vec<String> {
    grant_entries_with(user, FILE_SUFFIX)
}

/// Entries for a directory (`:(OI)(CI)F`, inheritable).
pub fn dir_grant_entries(user: &str) -> Vec<String> {
    grant_entries_with(user, DIR_SUFFIX)
}

/// The exact command that reproduces what `setup` runs. `is_dir` selects the
/// inheritable directory form — this is the string printed when tightening
/// fails and by `pingwaf doctor`.
pub fn remediation_command(path: &str, user: &str, is_dir: bool) -> String {
    let entries = if is_dir {
        dir_grant_entries(user)
    } else {
        file_grant_entries(user)
    };
    format!(
        "icacls \"{path}\" /inheritance:r /grant:r {}",
        entries.join(" ")
    )
}

/// Result of auditing one path's DACL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AclAudit {
    /// ACEs granting access to a broad principal, as `trustee:perm`.
    pub broad: Vec<String>,
    /// ACE lines that could not be attributed to a trustee.
    pub unparsed: Vec<String>,
}

impl AclAudit {
    /// True when nothing broad was found and every ACE was understood.
    pub fn is_clean(&self) -> bool {
        self.broad.is_empty() && self.unparsed.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trustee {
    Broad,
    Known,
    Unknown,
}

/// Parses `icacls <path>` output for `path` and reports broad principals.
///
/// Never panics and never modifies anything; unreadable or unclassifiable
/// input is reported through [`AclAudit::unparsed`].
pub fn audit_icacls_output(
    path: &str,
    output: &str,
    known_user: &str,
) -> AclAudit {
    let mut audit = AclAudit::default();
    for line in output.lines() {
        let Some((head, tail)) = split_ace(line) else {
            continue;
        };
        // A deny entry restricts access; it is not a grant.
        if tail.contains("DENY") {
            continue;
        }
        let Some(trustee) = trustee_of(head, path) else {
            audit.unparsed.push(line.trim().to_string());
            continue;
        };
        match classify_trustee(trustee, known_user) {
            Trustee::Broad => audit.broad.push(format!("{trustee}:{tail}")),
            Trustee::Known => {},
            Trustee::Unknown => {
                audit.unparsed.push(format!("{trustee}:{tail}"));
            },
        }
    }
    audit
}

/// Splits an `icacls` line into the part before the permission spec and the
/// permission spec itself. Returns `None` for summary / error lines.
fn split_ace(line: &str) -> Option<(&str, &str)> {
    let index = line.rfind(':')?;
    let head = &line[..index];
    let tail = &line[index + 1..];
    if looks_like_permissions(tail) {
        Some((head, tail))
    } else {
        None
    }
}

/// `icacls` permission specs are built from uppercase flags and rights only
/// (`F`, `RX`, `(OI)(CI)(F)`, `(I)(RX)`, `(CI)(S,WD,AD,X)`, `(DENY)(R)`).
/// Requiring that shape keeps localized summary and error lines out.
fn looks_like_permissions(tail: &str) -> bool {
    !tail.is_empty()
        && tail
            .chars()
            .all(|c| c.is_ascii_uppercase() || matches!(c, '(' | ')' | ','))
        && tail.chars().any(|c| c.is_ascii_uppercase())
}

/// Extracts the trustee of an ACE line: the first line of an entry starts with
/// the path, continuation lines start with the trustee only.
fn trustee_of<'a>(head: &'a str, path: &str) -> Option<&'a str> {
    let trimmed = head.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = match strip_path_prefix(head, path) {
        Some(rest) => rest,
        None => {
            // Anything that still looks like a path was not recognized (icacls
            // may have normalized it): never mistake a path for an account.
            if looks_like_path(trimmed) {
                return None;
            }
            trimmed
        },
    };
    let rest = rest.trim();
    if rest.is_empty() { None } else { Some(rest) }
}

/// Removes the leading path (case-insensitively, tolerating a trailing `\`)
/// from the head of an ACE line.
fn strip_path_prefix<'a>(head: &'a str, path: &str) -> Option<&'a str> {
    let prefix = path.trim_end_matches('\\');
    if prefix.is_empty() {
        return None;
    }
    let head = head.trim_start();
    let start = head.get(..prefix.len())?;
    if !start.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &head[prefix.len()..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

fn looks_like_path(text: &str) -> bool {
    text.starts_with("\\\\")
        || text.starts_with('/')
        || text.as_bytes().get(1).is_some_and(|c| *c == b':')
    // A drive-letter prefix (`C:\…`) is the only form icacls prints here.
}

fn classify_trustee(trustee: &str, known_user: &str) -> Trustee {
    let trustee = trustee.trim();
    if trustee.is_empty() {
        return Trustee::Unknown;
    }
    if is_sid(trustee) {
        return if BROAD_SIDS
            .iter()
            .any(|sid| sid.eq_ignore_ascii_case(trustee))
        {
            Trustee::Broad
        } else {
            Trustee::Known
        };
    }
    let account = trustee.rsplit('\\').next().unwrap_or(trustee);
    if BROAD_NAMES
        .iter()
        .any(|name| name.eq_ignore_ascii_case(account))
    {
        return Trustee::Broad;
    }
    let known = known_user.trim();
    if !known.is_empty() && account.eq_ignore_ascii_case(known) {
        return Trustee::Known;
    }
    // `icacls` writes the console (OEM) code page, so a localized account name
    // arrives as mojibake. It cannot be classified here: report it instead of
    // assuming it is harmless.
    if !trustee.is_ascii() {
        return Trustee::Unknown;
    }
    Trustee::Known
}

fn is_sid(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.len() > 4
        && lower.starts_with("s-1-")
        && lower[4..].chars().all(|c| c.is_ascii_digit() || c == '-')
}

/// Outcome of auditing a set of paths.
#[derive(Debug, Clone, Default)]
pub struct TreeAudit {
    /// Paths that were audited successfully.
    pub checked: Vec<PathBuf>,
    /// Paths granting access to a broad principal.
    pub broad: Vec<(PathBuf, Vec<String>)>,
    /// Paths whose ACL could not be read or fully understood.
    pub inconclusive: Vec<(PathBuf, Vec<String>)>,
}

/// Audits `paths` read-only. Paths that do not exist are skipped; a path whose
/// ACL cannot be read at all is reported as inconclusive.
pub fn audit_paths(paths: &[PathBuf], known_user: &str) -> TreeAudit {
    let mut tree = TreeAudit::default();
    for path in paths {
        if !path.exists() {
            continue;
        }
        let display = path.display().to_string().replace('/', "\\");
        let Some(output) = run_hidden("icacls", &[display.as_str()]) else {
            tree.inconclusive
                .push((path.clone(), vec!["无法执行 icacls".to_string()]));
            continue;
        };
        if !output.status.success() {
            tree.inconclusive
                .push((path.clone(), vec!["icacls 返回错误".to_string()]));
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let audit = audit_icacls_output(&display, &text, known_user);
        tree.checked.push(path.clone());
        if !audit.is_clean() {
            if !audit.broad.is_empty() {
                tree.broad.push((path.clone(), audit.broad));
            }
            if !audit.unparsed.is_empty() {
                tree.inconclusive.push((path.clone(), audit.unparsed));
            }
        }
    }
    tree
}

/// The data-directory tree `setup` tightens, plus the files that hold secrets
/// or runtime state.
pub fn audit_targets(
    layout: &crate::win::paths::Layout,
    config_path: &Path,
) -> Vec<PathBuf> {
    let mut targets = vec![
        layout.data_dir.clone(),
        layout.config_dir(),
        layout.logs_dir(),
        layout.run_dir(),
        layout.data_subdir(),
        layout.cache_dir(),
        layout.backups_dir(),
    ];
    for file in [config_path.to_path_buf(), layout.install_json()] {
        if file.exists() {
            targets.push(file);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real `icacls` output of a directory that still inherits `%ProgramData%`
    /// (Chinese locale: the summary line is localized, the names are not).
    const ZH_INHERITED: &str = "C:\\ProgramData\\PingWAF NT AUTHORITY\\SYSTEM:(I)(OI)(CI)(F)\r\n\
        BUILTIN\\Administrators:(I)(OI)(CI)(F)\r\n\
        BUILTIN\\Users:(I)(OI)(CI)(RX)\r\n\
        BUILTIN\\Users:(I)(CI)(WD,AD,WEA,WA)\r\n\
        CREATOR OWNER:(I)(OI)(CI)(IO)(F)\r\n\
        \r\n\
        \u{5df2}\u{6210}\u{529f}\u{5904}\u{7406} 1 \u{4e2a}\u{6587}\u{4ef6}; \u{5904}\u{7406} 0 \u{4e2a}\u{6587}\u{4ef6}\u{65f6}\u{5931}\u{8d25}\r\n";

    /// Real output after `pingwaf setup` tightened the tree.
    const ZH_TIGHTENED: &str = "C:\\ProgramData\\PingWAF NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n\
        BUILTIN\\Administrators:(OI)(CI)(F)\r\n\
        ZIRAN-HOMEPC\\ziran:(OI)(CI)(F)\r\n\
        \r\n\
        \u{5df2}\u{6210}\u{529f}\u{5904}\u{7406} 1 \u{4e2a}\u{6587}\u{4ef6}; \u{5904}\u{7406} 0 \u{4e2a}\u{6587}\u{4ef6}\u{65f6}\u{5931}\u{8d25}\r\n";

    /// English locale output (`icacls C:\\Windows\\Temp`), path with a space.
    const EN_INHERITED: &str = "C:\\ProgramData\\PingWAF BUILTIN\\Administrators:(F)\r\n\
        BUILTIN\\Users:(OI)(CI)(F)\r\n\
        Everyone:(OI)(CI)(F)\r\n\
        NT AUTHORITY\\Authenticated Users:(OI)(CI)(RX)\r\n\
        NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n\
        \r\n\
        Successfully processed 1 files; Failed processing 0 files\r\n";

    #[test]
    fn entries_are_one_trustee_each_with_well_known_sids() {
        assert_eq!(
            file_grant_entries("alice"),
            vec![
                "*S-1-5-18:F".to_string(),
                "*S-1-5-32-544:F".to_string(),
                "alice:F".to_string(),
            ]
        );
        // Empty or wildcard user names are skipped instead of reaching icacls.
        assert_eq!(file_grant_entries("  ").len(), 2);
        assert_eq!(file_grant_entries("*S-1-1-0").len(), 2);
        // Directories use inheritable entries so new files inherit them.
        assert_eq!(
            dir_grant_entries("alice"),
            vec![
                "*S-1-5-18:(OI)(CI)F".to_string(),
                "*S-1-5-32-544:(OI)(CI)F".to_string(),
                "alice:(OI)(CI)F".to_string(),
            ]
        );
    }

    #[test]
    fn remediation_uses_the_directory_form_for_directories() {
        let dir =
            remediation_command("C:\\ProgramData\\PingWAF", "alice", true);
        assert_eq!(
            dir,
            "icacls \"C:\\ProgramData\\PingWAF\" /inheritance:r /grant:r \
             *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F alice:(OI)(CI)F"
        );
        let file = remediation_command(
            "C:\\ProgramData\\PingWAF\\config\\pingwaf.toml",
            "alice",
            false,
        );
        assert!(file.ends_with("*S-1-5-32-544:F alice:F"));
        assert!(!file.contains("(OI)"));
        // An unknown user still yields the two well-known trustees.
        assert_eq!(
            remediation_command("C:\\d", "", true)
                .matches(":(OI)(CI)F")
                .count(),
            2
        );
    }

    #[test]
    fn inherited_users_access_is_detected_in_chinese_output() {
        let audit = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            ZH_INHERITED,
            "ziran",
        );
        assert!(
            audit
                .broad
                .iter()
                .any(|ace| ace.starts_with("BUILTIN\\Users:"))
        );
        assert_eq!(audit.broad.len(), 2, "both Users ACEs: {audit:?}");
        assert!(audit.unparsed.is_empty());
        assert!(!audit.is_clean());
    }

    #[test]
    fn tightened_tree_is_clean() {
        let audit = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            ZH_TIGHTENED,
            "ziran",
        );
        assert!(audit.is_clean(), "{audit:?}");
    }

    #[test]
    fn everyone_and_authenticated_users_are_detected_in_english_output() {
        let audit = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            EN_INHERITED,
            "ziran",
        );
        assert!(audit.broad.iter().any(|ace| ace.starts_with("Everyone:")));
        assert!(
            audit.broad.iter().any(
                |ace| ace.starts_with("NT AUTHORITY\\Authenticated Users:")
            )
        );
        assert!(
            !audit
                .broad
                .iter()
                .any(|ace| ace.starts_with("BUILTIN\\Administrators:"))
        );
        assert!(
            !audit
                .broad
                .iter()
                .any(|ace| ace.starts_with("NT AUTHORITY\\SYSTEM:"))
        );
    }

    #[test]
    fn raw_sids_are_matched_and_summary_lines_ignored() {
        let output = "C:\\ProgramData\\PingWAF S-1-5-32-545:(OI)(CI)(RX)\r\n\
            S-1-5-18:(OI)(CI)(F)\r\n\
            S-1-5-21-1234567890-1-2-1001:(OI)(CI)(F)\r\n\
            \r\n\
            Successfully processed 1 files; Failed processing 0 files\r\n";
        let audit = audit_icacls_output("C:\\ProgramData\\PingWAF", output, "");
        assert_eq!(audit.broad, vec!["S-1-5-32-545:(OI)(CI)(RX)"]);
        assert!(audit.unparsed.is_empty());
    }

    #[test]
    fn deny_entries_do_not_count_as_broad_access() {
        let output = "C:\\ProgramData\\PingWAF BUILTIN\\Users:(DENY)(OI)(CI)(F)\r\n\
            NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n";
        let audit = audit_icacls_output("C:\\ProgramData\\PingWAF", output, "");
        assert!(audit.is_clean(), "{audit:?}");
    }

    #[test]
    fn path_with_spaces_and_trailing_separator_is_handled() {
        let output = "C:\\Program Data\\PingWAF BUILTIN\\Users:(OI)(CI)(F)\r\n\
            NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n";
        let audit =
            audit_icacls_output("C:\\Program Data\\PingWAF\\", output, "");
        assert_eq!(audit.broad, vec!["BUILTIN\\Users:(OI)(CI)(F)"]);
        // A different path must never be mistaken for a trustee.
        let other = audit_icacls_output("D:\\other", output, "");
        assert!(other.broad.is_empty());
        assert_eq!(other.unparsed.len(), 1);
    }

    #[test]
    fn localized_or_mojibake_names_are_reported_not_ignored() {
        let output = "C:\\ProgramData\\PingWAF \u{5f20}\u{4e09}:(OI)(CI)(F)\r\n\
            NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n";
        // Not the known user, not ASCII: inconclusive rather than clean.
        let audit =
            audit_icacls_output("C:\\ProgramData\\PingWAF", output, "alice");
        assert!(audit.broad.is_empty());
        assert_eq!(audit.unparsed.len(), 1);
        // The same account when it is the installing user is expected.
        let known = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            output,
            "\u{5f20}\u{4e09}",
        );
        assert!(known.is_clean(), "{known:?}");
        // A localized broad alias is still detected.
        let alias = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            "C:\\ProgramData\\PingWAF BUILTIN\\\u{7528}\u{6237}:(OI)(CI)(RX)\r\n",
            "alice",
        );
        assert_eq!(alias.broad.len(), 1);
    }

    #[test]
    fn garbage_and_error_output_never_panic() {
        let audit = audit_icacls_output(
            "C:\\ProgramData\\PingWAF",
            "\u{65e0}\u{6548}\u{53c2}\u{6570}\u{201c}C:/ProgramData/PingWAF\u{201d}\r\nC:\\ProgramData\\PingWAF: \u{62d2}\u{7edd}\u{8bbf}\u{95ee}\u{3002}\r\n",
            "",
        );
        assert!(audit.broad.is_empty());
        assert!(audit.unparsed.is_empty());
    }
}
