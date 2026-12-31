//! Barrel freshness verification and deterministic diff generation.

use std::collections::BTreeSet;

use camino::Utf8Path;

use crate::file_io::normalize_lf;
use crate::types::{Diagnostic, EntryVerifyResult, ExportItem};

const MAX_LCS_CELLS: usize = 250_000;

/// Verifies an existing barrel file against expected generated content and export symbols.
///
/// Line endings are LF-normalized before comparing file text so CRLF-only differences report
/// as in sync. When out of sync, returns sorted missing and extra export names, a deterministic
/// unified-style diff covering both export changes and line differences, and sorted diagnostics.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::types::{ExportItem, ExportKind};
/// # use firkin::verify::verify_entry;
/// let expected = "export { Button } from \"./button\";\n";
/// let result = verify_entry(
///     "index",
///     Utf8Path::new("src/index.ts"),
///     expected,
///     &["Button".to_owned()],
///     Some("export { Button } from \"./button\";\r\n"),
///     Some(&[ExportItem { name: "Button".to_owned(), kind: ExportKind::Value, origin: None }]),
///     Vec::new(),
/// );
/// assert!(result.in_sync);
/// assert!(result.diff.is_empty());
/// ```
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn verify_entry(
    entry_name: &str,
    output_path: &Utf8Path,
    expected_content: &str,
    expected_exports: &[String],
    existing_text: Option<&str>,
    existing_exports: Option<&[ExportItem]>,
    prior_diagnostics: Vec<Diagnostic>,
) -> EntryVerifyResult {
    let mut diagnostics = prior_diagnostics;
    Diagnostic::sort_deterministic(&mut diagnostics);

    let expected_norm = normalize_lf(expected_content);
    let existing_norm = existing_text.map(normalize_lf);

    if let Some(ref existing) = existing_norm
        && existing.as_ref() == expected_norm.as_ref()
    {
        return EntryVerifyResult {
            name: entry_name.to_owned(),
            file: output_path.to_path_buf(),
            in_sync: true,
            diff: String::new(),
            missing_exports: Vec::new(),
            extra_exports: Vec::new(),
            diagnostics,
        };
    }

    let expected_set: BTreeSet<&str> = expected_exports.iter().map(String::as_str).collect();
    let existing_set: BTreeSet<&str> = existing_exports.unwrap_or(&[]).iter().map(|item| item.name.as_str()).collect();

    let missing_exports: Vec<String> = expected_set.difference(&existing_set).map(|&name| name.to_owned()).collect();
    let extra_exports: Vec<String> = existing_set.difference(&expected_set).map(|&name| name.to_owned()).collect();

    let diff =
        build_diff(output_path, existing_norm.as_deref(), expected_norm.as_ref(), &missing_exports, &extra_exports);

    EntryVerifyResult {
        name: entry_name.to_owned(),
        file: output_path.to_path_buf(),
        in_sync: false,
        diff,
        missing_exports,
        extra_exports,
        diagnostics,
    }
}

fn build_diff(
    output_path: &Utf8Path,
    existing: Option<&str>,
    expected: &str,
    missing_exports: &[String],
    extra_exports: &[String],
) -> String {
    let mut out = Vec::new();
    if existing.is_some() {
        out.push(format!("--- {output_path}"));
    } else {
        out.push(format!("--- {output_path} (missing)"));
    }
    out.push(format!("+++ {output_path} (expected)"));

    if !extra_exports.is_empty() || !missing_exports.is_empty() {
        out.push("@@ exports @@".to_owned());
        for name in extra_exports {
            out.push(format!("- {name}"));
        }
        for name in missing_exports {
            out.push(format!("+ {name}"));
        }
    }

    let old_text = existing.unwrap_or("");
    let line_ops = diff_lines(old_text, expected);
    if !line_ops.is_empty() {
        out.push("@@ lines @@".to_owned());
        out.extend(line_ops);
    } else if existing.is_some() && old_text != expected {
        out.push("@@ lines @@".to_owned());
        if old_text.ends_with('\n') && !expected.ends_with('\n') {
            out.push("- <trailing newline>".to_owned());
        } else if !old_text.ends_with('\n') && expected.ends_with('\n') {
            out.push("+ <trailing newline>".to_owned());
        } else {
            out.push("\\ Line ending or whitespace difference".to_owned());
        }
    }

    out.join("\n")
}

fn diff_lines(old: &str, new: &str) -> Vec<String> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let prefix = old_lines.iter().zip(&new_lines).take_while(|(left, right)| left == right).count();

    let old_rem = old_lines.get(prefix..).unwrap_or(&[]);
    let new_rem = new_lines.get(prefix..).unwrap_or(&[]);

    let suffix = old_rem.iter().rev().zip(new_rem.iter().rev()).take_while(|(left, right)| left == right).count();

    let old_mid = old_rem.get(..old_rem.len().saturating_sub(suffix)).unwrap_or(&[]);
    let new_mid = new_rem.get(..new_rem.len().saturating_sub(suffix)).unwrap_or(&[]);

    if old_mid.is_empty() && new_mid.is_empty() {
        return Vec::new();
    }
    if old_mid.is_empty() {
        return new_mid.iter().map(|line| format!("+ {line}")).collect();
    }
    if new_mid.is_empty() {
        return old_mid.iter().map(|line| format!("- {line}")).collect();
    }
    if old_mid.len().saturating_mul(new_mid.len()) > MAX_LCS_CELLS {
        let mut ops = Vec::with_capacity(old_mid.len() + new_mid.len());
        for line in old_mid {
            ops.push(format!("- {line}"));
        }
        for line in new_mid {
            ops.push(format!("+ {line}"));
        }
        return ops;
    }

    lcs_diff_lines(old_mid, new_mid)
}

fn lcs_diff_lines(old_mid: &[&str], new_mid: &[&str]) -> Vec<String> {
    let old_len = old_mid.len();
    let new_len = new_mid.len();
    let cols = new_len + 1;
    let mut dp = vec![0usize; (old_len + 1) * cols];

    for i in (0..old_len).rev() {
        for j in (0..new_len).rev() {
            let val = if old_mid.get(i) == new_mid.get(j) {
                dp.get((i + 1) * cols + (j + 1)).copied().unwrap_or(0) + 1
            } else {
                let down = dp.get((i + 1) * cols + j).copied().unwrap_or(0);
                let right = dp.get(i * cols + (j + 1)).copied().unwrap_or(0);
                down.max(right)
            };
            if let Some(cell) = dp.get_mut(i * cols + j) {
                *cell = val;
            }
        }
    }

    let mut ops = Vec::new();
    let mut i = 0;
    let mut j = 0;
    while i < old_len && j < new_len {
        let (Some(&old_line), Some(&new_line)) = (old_mid.get(i), new_mid.get(j)) else {
            break;
        };
        if old_line == new_line {
            i += 1;
            j += 1;
        } else {
            let down = dp.get((i + 1) * cols + j).copied().unwrap_or(0);
            let right = dp.get(i * cols + (j + 1)).copied().unwrap_or(0);
            if down >= right {
                ops.push(format!("- {old_line}"));
                i += 1;
            } else {
                ops.push(format!("+ {new_line}"));
                j += 1;
            }
        }
    }

    for &old_line in old_mid.get(i..).unwrap_or(&[]) {
        ops.push(format!("- {old_line}"));
    }
    for &new_line in new_mid.get(j..).unwrap_or(&[]) {
        ops.push(format!("+ {new_line}"));
    }
    ops
}

#[cfg(test)]
mod tests;
