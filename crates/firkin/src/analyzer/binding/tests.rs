use camino::Utf8PathBuf;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{Binding, BindingMap, ExportTable, ResolvedExports, StarConflict};
use crate::types::{ExportKind, ExportOrigin};

fn origin(module: &str, name: &str) -> ExportOrigin {
    ExportOrigin { module: Utf8PathBuf::from(module), name: name.to_owned() }
}

fn bound(kind: ExportKind, module: &str, name: &str) -> Binding {
    Binding::new(kind, Some(origin(module, name)))
}

fn map(entries: &[(&str, Binding)]) -> BindingMap {
    entries.iter().map(|(name, binding)| ((*name).to_owned(), binding.clone())).collect()
}

fn resolved(entries: &[(&str, Binding)], ambiguous: &[&str]) -> ResolvedExports {
    ResolvedExports {
        exports: map(entries),
        ambiguous: ambiguous.iter().map(|name| (*name).to_owned()).collect(),
        reaches_cut: false,
        reaches_own_barrel: false,
    }
}

fn finish_alone(table: ExportTable) -> ResolvedExports {
    table.finish(&FxHashMap::default())
}

#[test]
fn one_binding_through_two_stars_is_one_export_with_the_merged_kind() {
    let mut table = ExportTable::default();
    let left = resolved(&[("Shape", bound(ExportKind::Type, "shapes.ts", "Shape"))], &[]);
    let right = resolved(&[("Shape", bound(ExportKind::Value, "shapes.ts", "Shape"))], &[]);

    assert_eq!(table.merge_star(&left, false), Vec::new());
    assert_eq!(table.merge_star(&right, false), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[("Shape", bound(ExportKind::Value, "shapes.ts", "Shape"))], &[]));
}

#[test]
fn two_bindings_through_stars_are_ambiguous_and_left_out_whatever_a_later_star_says() {
    let mut table = ExportTable::default();
    let red = resolved(&[("color", bound(ExportKind::Value, "red.ts", "color"))], &[]);
    let blue = resolved(&[("color", bound(ExportKind::Value, "blue.ts", "color"))], &[]);

    assert_eq!(table.merge_star(&red, false), Vec::new());
    assert_eq!(
        table.merge_star(&blue, false),
        vec![StarConflict {
            name: "color".to_owned(),
            first: origin("red.ts", "color"),
            second: origin("blue.ts", "color")
        }]
    );
    // A third star with either binding neither restores the name nor reports it again.
    assert_eq!(table.merge_star(&red, false), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[], &["color"]));
}

#[test]
fn an_own_export_shadows_stars_and_their_ambiguity() {
    let own = map(&[("color", bound(ExportKind::Value, "pick.ts", "color"))]);
    let mut table = ExportTable::new(own, None);
    let red = resolved(&[("color", bound(ExportKind::Value, "red.ts", "color"))], &["tone"]);
    let blue = resolved(&[("color", bound(ExportKind::Value, "blue.ts", "color"))], &[]);

    assert_eq!(table.merge_star(&red, false), Vec::new());
    assert_eq!(table.merge_star(&blue, false), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[("color", bound(ExportKind::Value, "pick.ts", "color"))], &["tone"]));
}

#[test]
fn default_never_passes_through_a_star_and_export_type_star_makes_types() {
    let mut table = ExportTable::default();
    let target = resolved(
        &[("default", bound(ExportKind::Value, "a.ts", "default")), ("run", bound(ExportKind::Value, "a.ts", "run"))],
        &["default"],
    );

    assert_eq!(table.merge_star(&target, true), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[("run", bound(ExportKind::Type, "a.ts", "run"))], &[]));
}

#[test]
fn an_unknown_origin_cannot_be_shown_to_differ_so_the_first_star_keeps_the_name() {
    let mut table = ExportTable::default();
    let unknown = resolved(&[("x", Binding::new(ExportKind::Type, None))], &[]);
    let known = resolved(&[("x", bound(ExportKind::Value, "b.ts", "x"))], &[]);

    assert_eq!(table.merge_star(&unknown, false), Vec::new());
    assert_eq!(table.merge_star(&known, false), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[("x", Binding::new(ExportKind::Value, None))], &[]));
}

#[test]
fn a_named_reexport_resolves_through_its_walked_target_and_keeps_a_type_hop() {
    let own = map(&[
        ("Shape", bound(ExportKind::Value, "facade.ts", "Shape")),
        ("Area", bound(ExportKind::Type, "facade.ts", "area")),
        ("ns", bound(ExportKind::Value, "facade.ts", "*")),
        ("gone", bound(ExportKind::Value, "facade.ts", "gone")),
        ("local", bound(ExportKind::Value, "self.ts", "local")),
    ]);
    let facade = resolved(
        &[
            ("Shape", bound(ExportKind::Type, "shapes.ts", "Shape")),
            ("area", bound(ExportKind::Value, "shapes.ts", "area")),
            ("*", bound(ExportKind::Value, "never.ts", "*")),
        ],
        &[],
    );
    let targets = FxHashMap::from_iter([(Utf8PathBuf::from("facade.ts"), &facade)]);

    let out = ExportTable::new(own, None).finish(&targets);
    assert_eq!(
        out,
        resolved(
            &[
                ("Shape", bound(ExportKind::Type, "shapes.ts", "Shape")),
                ("Area", bound(ExportKind::Type, "shapes.ts", "area")),
                // A namespace object is its own binding; a name the target lacks keeps its next hop.
                ("ns", bound(ExportKind::Value, "facade.ts", "*")),
                ("gone", bound(ExportKind::Value, "facade.ts", "gone")),
                ("local", bound(ExportKind::Value, "self.ts", "local")),
            ],
            &[],
        )
    );
    assert_eq!(out.ambiguous, FxHashSet::default());
}

#[test]
fn the_own_barrels_binding_of_a_name_agrees_with_any_other_binding_of_it() {
    let own = Utf8PathBuf::from("index.ts");
    let mut table = ExportTable::new(BindingMap::default(), Some(own));
    let through_own = resolved(&[("z", bound(ExportKind::Value, "index.ts", "z"))], &[]);
    let declared = resolved(&[("z", bound(ExportKind::Value, "f1.ts", "z"))], &[]);

    assert_eq!(table.merge_star(&through_own, false), Vec::new());
    assert_eq!(table.merge_star(&declared, false), Vec::new());
    assert_eq!(finish_alone(table), resolved(&[("z", bound(ExportKind::Value, "f1.ts", "z"))], &[]));
}

#[test]
fn a_named_reexport_missing_from_a_target_that_stars_the_own_barrel_stands_for_the_own_barrels_name() {
    let own = Utf8PathBuf::from("index.ts");
    let table = ExportTable::new(map(&[("z", bound(ExportKind::Value, "relay.ts", "z"))]), Some(own));
    let relay = ResolvedExports { reaches_cut: true, reaches_own_barrel: true, ..resolved(&[], &[]) };
    let targets: FxHashMap<Utf8PathBuf, &ResolvedExports> =
        FxHashMap::from_iter([(Utf8PathBuf::from("relay.ts"), &relay)]);

    let mut expected = resolved(&[("z", bound(ExportKind::Value, "index.ts", "z"))], &[]);
    expected.reaches_cut = false;
    assert_eq!(table.finish(&targets), expected);
}

#[test]
fn a_named_reexport_missing_from_a_target_with_only_a_cycle_cut_is_bound_through_the_cycle() {
    let own = Utf8PathBuf::from("index.ts");
    let table = ExportTable::new(map(&[("z", bound(ExportKind::Value, "relay.ts", "z"))]), Some(own));
    let relay = ResolvedExports { reaches_cut: true, ..resolved(&[], &[]) };
    let targets: FxHashMap<Utf8PathBuf, &ResolvedExports> =
        FxHashMap::from_iter([(Utf8PathBuf::from("relay.ts"), &relay)]);

    let mut through_cycle = bound(ExportKind::Value, "index.ts", "z");
    through_cycle.through_cycle = true;
    assert_eq!(table.finish(&targets), resolved(&[("z", through_cycle)], &[]));
}

#[test]
fn a_star_that_reaches_the_own_barrel_by_any_route_clears_the_cycle_mark() {
    let own = Utf8PathBuf::from("index.ts");
    let mut through_cycle = bound(ExportKind::Value, "index.ts", "z");
    through_cycle.through_cycle = true;
    let via_cycle = resolved(&[("z", through_cycle.clone())], &[]);
    let via_own = ResolvedExports {
        reaches_cut: true,
        reaches_own_barrel: true,
        ..resolved(&[("z", bound(ExportKind::Value, "index.ts", "z"))], &[])
    };
    let mut table = ExportTable::new(BindingMap::default(), Some(own));
    assert_eq!(table.merge_star(&via_cycle, false), Vec::new());
    assert_eq!(table.merge_star(&via_own, false), Vec::new());

    let expected = ResolvedExports {
        reaches_cut: true,
        reaches_own_barrel: true,
        ..resolved(&[("z", bound(ExportKind::Value, "index.ts", "z"))], &[])
    };
    assert_eq!(finish_alone(table), expected);
}
