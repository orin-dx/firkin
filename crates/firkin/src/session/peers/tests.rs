use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8PathBuf;

use super::{MAX_PASSES, add_peer_inputs, dependency_order, entries_key, settle};
use crate::session::entry::PlannedEntry;
use crate::types::EntryPlan;

fn planned(name: &str, inputs: &[&str]) -> PlannedEntry {
    let mut inputs: Vec<Utf8PathBuf> = inputs.iter().map(Utf8PathBuf::from).collect();
    inputs.sort();
    PlannedEntry {
        plan: EntryPlan {
            name: name.to_owned(),
            output_path: Utf8PathBuf::from(format!("/p/{name}/index.ts")),
            content: String::new(),
            export_count: 0,
            export_names: Vec::new(),
            omitted_exports: BTreeMap::new(),
            inputs,
            matched_files: Vec::new(),
            excluded_counts: BTreeMap::new(),
            file_decisions: Vec::new(),
            diagnostics: Vec::new(),
        },
        matched_omit: BTreeSet::new(),
    }
}

fn outputs() -> Vec<Utf8PathBuf> {
    ["a", "b", "c"].iter().map(|name| Utf8PathBuf::from(format!("/p/{name}/index.ts"))).collect()
}

#[test]
fn dependency_order_plans_each_reader_after_the_peers_it_reads() {
    let entries = vec![
        planned("a", &["/p/a/x.ts", "/p/b/index.ts"]),
        planned("b", &["/p/b/y.ts", "/p/c/index.ts"]),
        planned("c", &["/p/c/z.ts"]),
    ];
    assert_eq!(dependency_order(&entries, &outputs()), vec![1, 0]);
}

#[test]
fn dependency_order_lists_each_entry_of_a_cycle_once() {
    let entries =
        vec![planned("a", &["/p/b/index.ts"]), planned("b", &["/p/a/index.ts"]), planned("c", &["/p/c/z.ts"])];
    assert_eq!(dependency_order(&entries, &outputs()), vec![1, 0]);
}

#[test]
fn dependency_order_is_empty_when_no_entry_reads_a_peer() {
    let entries = vec![planned("a", &["/p/a/index.ts"]), planned("b", &[]), planned("c", &[])];
    assert_eq!(dependency_order(&entries, &outputs()), Vec::<usize>::new());
}

#[test]
fn peer_inputs_are_added_through_every_peer_an_entry_reaches() {
    let mut entries = [
        planned("a", &["/p/a/x.ts", "/p/b/index.ts"]),
        planned("b", &["/p/b/y.ts", "/p/c/index.ts"]),
        planned("c", &["/p/c/z.ts", "/p/a/index.ts"]),
    ];
    add_peer_inputs(&mut entries.iter_mut().map(|entry| &mut entry.plan).collect::<Vec<_>>(), &outputs());
    let inputs = |index: usize| -> Vec<&str> { entries[index].plan.inputs.iter().map(|path| path.as_str()).collect() };
    assert_eq!(
        inputs(0),
        vec!["/p/a/index.ts", "/p/a/x.ts", "/p/b/index.ts", "/p/b/y.ts", "/p/c/index.ts", "/p/c/z.ts"]
    );
    assert_eq!(
        inputs(2),
        vec!["/p/a/index.ts", "/p/a/x.ts", "/p/b/index.ts", "/p/b/y.ts", "/p/c/index.ts", "/p/c/z.ts"]
    );
}

/// Each pass gives entry `a` content it never had before, so no state repeats and only the pass cap stops the loop.
#[test]
fn plans_that_change_every_pass_stop_at_the_pass_cap_with_a_warning() {
    let mut entries = vec![planned("a", &[]), planned("b", &[])];
    let mut passes = 0;
    let warning = settle(&mut entries, entries_key, |planned| {
        passes += 1;
        planned[0].plan.content = format!("pass {passes}");
        Ok(vec!["a".to_owned()])
    })
    .unwrap()
    .unwrap();
    assert_eq!(passes, MAX_PASSES);
    assert_eq!(MAX_PASSES, 64);
    assert_eq!(entries[0].plan.content, "pass 64");
    assert_eq!(warning.code, "plan.peers-unsettled");
    assert_eq!(
        warning.message,
        "entries `a` re-export peer barrels whose plans never settle (they still changed after 64 passes); their \
         barrels are from the last pass"
    );
    assert_eq!(warning.fields.get("entries").map(String::as_str), Some("a"));
}

#[test]
fn plans_that_settle_before_the_cap_give_no_warning() {
    let mut entries = vec![planned("a", &[]), planned("b", &[])];
    let mut passes = 0;
    let warning = settle(&mut entries, entries_key, |planned| {
        passes += 1;
        if passes > 3 {
            return Ok(Vec::new());
        }
        planned[0].plan.content = format!("pass {passes}");
        Ok(vec!["a".to_owned()])
    })
    .unwrap();
    assert_eq!(warning, None);
    assert_eq!(passes, 4);
}
