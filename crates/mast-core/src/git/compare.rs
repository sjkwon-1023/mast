use serde::Serialize;

use super::{
    check_output, validate_file, validate_root, GitChange, GitReader, GitStatus, CONTROL_BYTES,
    DIFF_ARGS, MAX_ENTRIES, STATUS_BYTES,
};

#[derive(Debug, Serialize)]
pub struct GitWorktree {
    pub path: String,
    pub branch: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GitTargets {
    pub worktrees: Vec<GitWorktree>,
    pub refs: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct GitComparison {
    pub base: String,
    pub head: String,
    pub additions: u64,
    pub deletions: u64,
}

pub(super) fn parse_worktrees(bytes: &[u8]) -> Result<Vec<GitWorktree>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Git worktree paths are not valid UTF-8".to_owned())?;
    let mut trees = Vec::new();
    for record in text.split("\0\0").filter(|s| !s.is_empty()) {
        let mut fields = record.split('\0');
        let path = fields
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .ok_or("Malformed Git worktree record")?;
        if fields
            .clone()
            .any(|s| s == "bare" || s.starts_with("prunable"))
        {
            continue;
        }
        validate_root(path)?;
        let branch = fields
            .find_map(|s| s.strip_prefix("branch "))
            .map(str::to_owned);
        trees.push(GitWorktree {
            path: path.to_owned(),
            branch,
        });
    }
    Ok(trees)
}

pub fn targets(distro: Option<&str>, root: &str) -> Result<GitTargets, String> {
    validate_root(root)?;
    let reader = GitReader::new(distro);
    let trees = reader.run(
        root,
        &["worktree", "list", "--porcelain", "-z"],
        CONTROL_BYTES,
    )?;
    check_output(&trees, false, false)?;
    let worktrees = parse_worktrees(&trees.stdout)?;
    let count = format!("--count={}", MAX_ENTRIES + 1);
    let output = reader.run(
        root,
        &[
            "for-each-ref",
            &count,
            "--format=%(refname)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ],
        STATUS_BYTES,
    )?;
    check_output(&output, false, true)?;
    let end = output
        .stdout
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let text = std::str::from_utf8(&output.stdout[..end])
        .map_err(|_| "Git ref names are not valid UTF-8".to_owned())?;
    let mut names = text.lines();
    let refs = names
        .by_ref()
        .take(MAX_ENTRIES)
        .map(str::to_owned)
        .collect();
    Ok(GitTargets {
        worktrees,
        refs,
        truncated: output.stdout_truncated || names.next().is_some(),
    })
}

pub(super) fn validate_range(base: &str, head: &str) -> Result<(), String> {
    if matches!(base.len(), 40 | 64)
        && head.len() == base.len()
        && base
            .bytes()
            .chain(head.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        return Ok(());
    }
    Err("Expected two full Git object IDs".into())
}

pub fn compare(distro: Option<&str>, path: &str, reference: &str) -> Result<GitStatus, String> {
    validate_root(path)?;
    if !["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .any(|p| reference.starts_with(p))
        || reference.contains('\0')
    {
        return Err("Choose a local branch, remote-tracking branch or tag".into());
    }
    let reader = GitReader::new(distro);
    let root = reader.resolve_root(path)?;
    // show-ref --verify 는 이름 전체를 대조하므로 사용자 입력을 리비전 식으로 해석하지 않는다.
    let names = reader.control(
        &root,
        &["show-ref", "--verify", "--hash", "--", "HEAD", reference],
    )?;
    let (head, tip) = names
        .split_once('\n')
        .ok_or("Git did not resolve both commits")?;
    validate_range(head, tip)?;
    let base = reader.control(&root, &["merge-base", tip, head])?;
    validate_range(&base, head)?;
    let symbolic = reader.control(&root, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    let branch = symbolic.strip_prefix("refs/heads/").map(str::to_owned);
    let mut args = DIFF_ARGS.to_vec();
    args.extend(["--raw", "--numstat", "-z", &base, head, "--"]);
    let output = reader.run(&root, &args, STATUS_BYTES)?;
    check_output(&output, false, true)?;
    let mut comparison = GitComparison {
        base,
        head: head.into(),
        additions: 0,
        deletions: 0,
    };
    let (entries, truncated) =
        parse_changes(&output.stdout, output.stdout_truncated, &mut comparison)?;
    Ok(GitStatus {
        root,
        branch,
        unborn: false,
        entries,
        truncated,
        comparison: Some(comparison),
    })
}

// --raw --numstat -z 는 파일 상태와 경로를 먼저, 줄 수와 경로를 나중에 보낸다.
// 두 묶음 모두 이름이 바뀐 경우에만 경로 두 개를 NUL로 구분한다.
fn parse_changes(
    bytes: &[u8],
    truncated: bool,
    counts: &mut GitComparison,
) -> Result<(Vec<GitChange>, bool), String> {
    let end = bytes.iter().rposition(|b| *b == 0).map_or(0, |i| i + 1);
    if end != bytes.len() && !truncated {
        return Err("Incomplete branch diff".into());
    }
    let text = std::str::from_utf8(&bytes[..end])
        .map_err(|_| "Git branch diff contains a filename that is not valid UTF-8".to_owned())?;
    let mut fields = text.split_terminator('\0');
    let mut entries = Vec::new();
    let mut stats = 0;
    while let Some(record) = fields.next() {
        if record.starts_with(':') {
            if entries.len() == MAX_ENTRIES {
                return Ok((entries, true));
            }
            let status = record
                .rsplit(' ')
                .next()
                .and_then(|s| s.chars().next())
                .filter(|c| matches!(c, 'A' | 'C' | 'D' | 'M' | 'R' | 'T'))
                .ok_or("Invalid Git change type")?;
            let original = if matches!(status, 'R' | 'C') {
                fields.next()
            } else {
                None
            };
            let Some(path) = fields.next() else {
                if truncated {
                    break;
                }
                return Err("Missing path in branch diff".into());
            };
            validate_file(path)?;
            if let Some(from) = original {
                validate_file(from)?;
            }
            entries.push(GitChange {
                path: path.into(),
                original_path: original.map(str::to_owned),
                index_status: status.into(),
                worktree_status: ".".into(),
                untracked: false,
                conflicted: false,
            });
        } else {
            let mut parts = record.splitn(3, '\t');
            let mut number = || match parts.next() {
                Some("-") => Ok(0),
                Some(n) => n.parse::<u64>().map_err(|_| "Invalid line count"),
                None => Err("Missing line count"),
            };
            counts.additions += number()?;
            counts.deletions += number()?;
            if parts.next().ok_or("Missing numstat path")?.is_empty() && fields.nth(1).is_none() {
                if truncated {
                    break;
                }
                return Err("Incomplete rename in branch diff".into());
            }
            stats += 1;
        }
    }
    if stats != entries.len() && !truncated {
        return Err("Incomplete branch diff statistics".into());
    }
    Ok((entries, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_diff_never_exposes_incomplete_names_or_complete_totals() {
        let mut counts = GitComparison {
            base: "a".repeat(40),
            head: "b".repeat(40),
            additions: 0,
            deletions: 0,
        };
        let bytes = b":100644 100644 aa bb M\0one\0:100644 100644 aa bb R100\0old\0new\0\
                      1\t2\tone\0-\t-\t\0old\0new\0";
        for len in 0..bytes.len() {
            let (entries, truncated) = parse_changes(&bytes[..len], true, &mut counts).unwrap();
            assert!(truncated);
            if let Some(rename) = entries.get(1) {
                assert_eq!(rename.original_path.as_deref(), Some("old"));
                assert_eq!(rename.path, "new");
            }
        }
        assert!(parse_changes(&bytes[..bytes.len() - 1], false, &mut counts).is_err());
        counts.additions = 0;
        counts.deletions = 0;
        let (entries, truncated) = parse_changes(bytes, false, &mut counts).unwrap();
        assert!(!truncated);
        assert_eq!(entries.len(), 2);
        assert_eq!((counts.additions, counts.deletions), (1, 2));
    }
}
