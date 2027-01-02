use std::collections::BTreeMap;

use camino::Utf8PathBuf;

use super::super::peers::settle;
use super::{add_member_inputs, changed_entry_names, member_plans, members_key, needs_member_plans};
use crate::types::{
    CyclePolicy, EntryPlan, FollowPolicy, ProjectPlan, ProjectSettings, Provenanced, ResolvedExtension, TypeFormat,
    ValueSource,
};

fn entry(output: &str, content: &str, inputs: &[&str]) -> EntryPlan {
    let mut inputs: Vec<Utf8PathBuf> = inputs.iter().map(Utf8PathBuf::from).collect();
    inputs.sort();
    EntryPlan {
        name: "index".to_owned(),
        output_path: Utf8PathBuf::from(output),
        content: content.to_owned(),
        export_count: 0,
        export_names: Vec::new(),
        omitted_exports: BTreeMap::new(),
        inputs,
        matched_files: Vec::new(),
        excluded_counts: BTreeMap::new(),
        file_decisions: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn project(root: &str, follow: FollowPolicy, entries: Vec<EntryPlan>) -> ProjectPlan {
    let root = Utf8PathBuf::from(root);
    ProjectPlan {
        project_root: root.clone(),
        settings: ProjectSettings {
            project_root: root,
            tsconfig_path: Provenanced::new(None, ValueSource::Default),
            tsconfig_extends: Vec::new(),
            type_format: Provenanced::new(TypeFormat::Declaration, ValueSource::Default),
            strip_internal: Provenanced::new(true, ValueSource::Default),
            specifier_extension: Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            cycles: Provenanced::new(CyclePolicy::Warn, ValueSource::Default),
            follow: Provenanced::new(follow, ValueSource::Default),
            header: Provenanced::new(false, ValueSource::Default),
            exclude: Provenanced::new(Vec::new(), ValueSource::Default),
            omit: Provenanced::new(Vec::new(), ValueSource::Default),
            entries: Provenanced::new(Vec::new(), ValueSource::Default),
            enabled: Provenanced::new(true, ValueSource::Default),
        },
        entries,
        diagnostics: Vec::new(),
    }
}

#[test]
fn member_plans_are_every_other_projects_barrels() {
    let plans = vec![
        project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "A", &[])]),
        project("/w/b", FollowPolicy::Never, vec![entry("/w/b/index.ts", "B", &[])]),
    ];
    assert_eq!(member_plans(&plans, 0), vec![(Utf8PathBuf::from("/w/b/index.ts"), "B".to_owned())]);
    assert_eq!(member_plans(&plans, 1), vec![(Utf8PathBuf::from("/w/a/index.ts"), "A".to_owned())]);
}

#[test]
fn a_project_needs_member_plans_when_it_follows_or_read_a_member_barrel() {
    let members = vec![(Utf8PathBuf::from("/w/b/index.ts"), String::new())];
    let reader = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "", &["/w/b/index.ts"])]);
    let follower = project("/w/a", FollowPolicy::Workspace, vec![entry("/w/a/index.ts", "", &["/w/a/x.ts"])]);
    let neither = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "", &["/w/a/x.ts"])]);
    assert!(needs_member_plans(&reader, &members));
    assert!(needs_member_plans(&follower, &members));
    assert!(!needs_member_plans(&neither, &members));
}

#[test]
fn a_project_needs_member_plans_when_it_tried_a_member_barrel_not_on_disk() {
    let members = vec![(Utf8PathBuf::from("/w/b/index.ts"), String::new())];
    let bare = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "", &["/w/b/index"])]);
    let js = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "", &["/w/b/index.js"])]);
    let sibling = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "", &["/w/b/other"])]);
    assert!(needs_member_plans(&bare, &members));
    assert!(needs_member_plans(&js, &members));
    assert!(!needs_member_plans(&sibling, &members));
}

#[test]
fn changed_entry_names_ignore_a_change_in_project_diagnostics_only() {
    let before = project("/w/a", FollowPolicy::Never, vec![entry("/w/a/index.ts", "A", &[])]);
    let mut after = before.clone();
    after.diagnostics.push(crate::types::Diagnostic::new(
        crate::types::DiagnosticLevel::Info,
        crate::types::DiagnosticCode::ProjectDisabled,
        "x",
        None,
    ));
    assert_eq!(changed_entry_names(&before, &after), Vec::<String>::new());
    after.entries[0].content = "A2".to_owned();
    assert_eq!(changed_entry_names(&before, &after), vec!["index".to_owned()]);
}

#[test]
fn member_inputs_are_added_across_projects_through_every_barrel_reached() {
    let mut plans = vec![
        project("/w/a", FollowPolicy::Workspace, vec![entry("/w/a/index.ts", "", &["/w/a/x.ts", "/w/b/index.ts"])]),
        project("/w/b", FollowPolicy::Workspace, vec![entry("/w/b/index.ts", "", &["/w/b/y.ts", "/w/c/index.ts"])]),
        project("/w/c", FollowPolicy::Never, vec![entry("/w/c/index.ts", "", &["/w/c/z.ts"])]),
    ];
    add_member_inputs(&mut plans);
    let inputs = |index: usize| -> Vec<&str> { plans[index].entries[0].inputs.iter().map(|p| p.as_str()).collect() };
    assert_eq!(inputs(0), vec!["/w/a/x.ts", "/w/b/index.ts", "/w/b/y.ts", "/w/c/index.ts", "/w/c/z.ts"]);
    assert_eq!(inputs(1), vec!["/w/b/y.ts", "/w/c/index.ts", "/w/c/z.ts"]);
    assert_eq!(inputs(2), vec!["/w/c/z.ts"]);
}

#[test]
fn members_key_tells_apart_states_so_oscillating_plans_are_reported() {
    let mut plans = vec![project("/w/a", FollowPolicy::Workspace, vec![entry("/w/a/index.ts", "A", &[])])];
    let toggled = vec![project("/w/a", FollowPolicy::Workspace, vec![entry("/w/a/index.ts", "B", &[])])];
    assert_ne!(members_key(&plans), members_key(&toggled));
    assert_eq!(members_key(&plans).len(), 1);
    let warning = settle(&mut plans, members_key, |plans| {
        let entry = &mut plans[0].entries[0];
        entry.content = if entry.content == "A" { "B".to_owned() } else { "A".to_owned() };
        Ok(vec![entry.name.clone()])
    });
    let message = warning.ok().flatten().map(|diagnostic| diagnostic.message);
    assert_eq!(
        message.as_deref(),
        Some(
            "entries `index` re-export peer barrels whose plans never settle (pass 2 repeats an earlier state); their \
             barrels are from the last pass"
        )
    );
}
