//! Session equivalence: whatever a long-lived `Session` has cached, its plan equals a fresh session's plan.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use camino::{Utf8Path, Utf8PathBuf};
use firkin::config::CliOverrides;
use firkin::session::Session;
use proptest::prelude::*;
use tempfile::TempDir;

/// Files the sequence writes and deletes. Both barrels an entry can own are among them, so a file can be a member in
/// one step and the entry's own barrel in the next.
const FILES: &[&str] = &["src/a.ts", "src/b.ts", "src/index.ts", "src/other.ts", "src/sub/c.ts", "src/sub/index.ts"];

/// Statements a file is built from: local, `@internal`, type, default and star exports, named re-exports, and a
/// syntax error.
const STATEMENTS: &[&str] = &[
    "export const Alpha = 1;",
    "export const Beta = 2;",
    "/** @internal */\nexport const Hidden = 3;",
    "export type Shape = { id: string };",
    "/** @internal */\nexport type Shape = { id: number };",
    "export default 4;",
    "export * from \"./index\";",
    "export * from \"./sub/index\";",
    "export * from \"./a\";",
    "/** @internal */\nexport * from \"./b\";",
    "export * from \"../index\";",
    "export * from \"./c\";",
    "export type * from \"./other\";",
    "export { Alpha as Renamed } from \"./a\";",
    "export const = ;",
];

#[derive(Debug, Clone)]
enum Step {
    Write { file: usize, statements: Vec<usize> },
    Delete { file: usize },
    Configure { entries: usize, strip_internal: bool, omit: bool },
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (0..FILES.len(), prop::collection::vec(0..STATEMENTS.len(), 0..=4))
            .prop_map(|(file, statements)| Step::Write { file, statements }),
        1 => (0..FILES.len()).prop_map(|file| Step::Delete { file }),
        2 => (0..ENTRY_SETS.len(), any::<bool>(), any::<bool>())
            .prop_map(|(entries, strip_internal, omit)| Step::Configure { entries, strip_internal, omit }),
    ]
}

const ENTRY_SETS: &[&[(&str, &str)]] = &[
    &[("main", "src/index.ts")],
    &[("main", "src/other.ts")],
    &[("main", "src/index.ts"), ("sub", "src/sub/index.ts")],
    &[("main", "src/other.ts"), ("sub", "src/sub/index.ts")],
    &[("main", "src/sub/index.ts")],
];

fn overrides(entries: usize, strip_internal: bool, omit: bool) -> CliOverrides {
    let entries: BTreeMap<String, String> =
        ENTRY_SETS[entries].iter().map(|(name, path)| ((*name).to_owned(), (*path).to_owned())).collect();
    CliOverrides {
        entries,
        strip_internal: Some(strip_internal),
        omit: Some(if omit { vec!["Beta".to_owned()] } else { Vec::new() }),
        header: Some(false),
        ..CliOverrides::default()
    }
}

/// Writes `content` and gives the file an mtime no earlier write had, so the cache's stamp check always sees the edit.
fn write(root: &Utf8Path, rel: &str, content: &str, tick: &mut u64) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    *tick += 1;
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + *tick);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
}

/// The plan, or the error text when planning fails, so a warm and a cold failure compare too.
fn plan(session: &Session, root: &Utf8Path, overrides: &CliOverrides) -> Result<firkin::types::ProjectPlan, String> {
    session.plan_project(root, None, None, overrides).map_err(|err| err.to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn warm_session_plans_equal_cold_session_plans_after_any_edits_and_config_changes(
        steps in prop::collection::vec(step_strategy(), 1..=10),
    ) {
        let dir = TempDir::new().unwrap();
        let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(dir.path()).unwrap()).unwrap();
        let mut tick = 0;
        write(&root, "tsconfig.json", "{}\n", &mut tick);
        for (i, rel) in FILES.iter().enumerate() {
            write(&root, rel, &format!("export const F{i} = {i};\n"), &mut tick);
        }

        let warm = Session::new();
        let mut current = overrides(0, true, false);
        prop_assert_eq!(plan(&warm, &root, &current), plan(&Session::new(), &root, &current));
        for step in steps {
            match step {
                Step::Write { file, statements } => {
                    let body: String = statements.iter().map(|&s| format!("{}\n", STATEMENTS[s])).collect();
                    write(&root, FILES[file], &body, &mut tick);
                }
                Step::Delete { file } => drop(std::fs::remove_file(root.join(FILES[file]))),
                Step::Configure { entries, strip_internal, omit } => current = overrides(entries, strip_internal, omit),
            }
            prop_assert_eq!(plan(&warm, &root, &current), plan(&Session::new(), &root, &current));
        }
    }
}
