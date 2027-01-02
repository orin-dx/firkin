use camino::Utf8PathBuf;

use super::*;

fn make_file(rel: &str, exports: &[(&str, ExportKind)]) -> FileExports {
    FileExports {
        rel_path: RelativePath::new(rel),
        abs_path: Utf8PathBuf::from(format!("/pkg/src/{rel}")),
        module: Utf8PathBuf::from(format!("/pkg/src/{rel}")),
        exports: exports.iter().map(|&(name, kind)| ExportItem { name: name.to_owned(), kind, origin: None }).collect(),
        internal_omitted: 0,
        own_barrel_skipped: 0,
        star_cycle_skipped: 0,
    }
}

fn opts(type_format: TypeFormat, extension: ResolvedExtension, header: bool) -> GenerateOptions<'static> {
    GenerateOptions { type_format, extension, header, omit: &[] }
}

#[test]
fn format_specifier_none_strips_ts_extensions_and_nested_index() {
    assert_eq!(format_specifier(&RelativePath::new("button.ts"), ResolvedExtension::None), "./button");
    assert_eq!(format_specifier(&RelativePath::new("button.tsx"), ResolvedExtension::None), "./button");
    assert_eq!(format_specifier(&RelativePath::new("mod.mts"), ResolvedExtension::None), "./mod");
    assert_eq!(format_specifier(&RelativePath::new("mod.cts"), ResolvedExtension::None), "./mod");
    assert_eq!(
        format_specifier(&RelativePath::new("icons/payments/index.tsx"), ResolvedExtension::None),
        "./icons/payments"
    );
    assert_eq!(
        format_specifier(&RelativePath::new("icons/payments/index.ts"), ResolvedExtension::None),
        "./icons/payments"
    );
    assert_eq!(format_specifier(&RelativePath::new("index.ts"), ResolvedExtension::None), "./index");
    assert_eq!(format_specifier(&RelativePath::new("index/index.ts"), ResolvedExtension::None), "./index");
}

#[test]
fn format_specifier_js_rewrites_extensions_and_preserves_index() {
    assert_eq!(format_specifier(&RelativePath::new("button.ts"), ResolvedExtension::Js), "./button.js");
    assert_eq!(format_specifier(&RelativePath::new("button.tsx"), ResolvedExtension::Js), "./button.js");
    assert_eq!(format_specifier(&RelativePath::new("mod.mts"), ResolvedExtension::Js), "./mod.mjs");
    assert_eq!(format_specifier(&RelativePath::new("mod.cts"), ResolvedExtension::Js), "./mod.cjs");
    assert_eq!(format_specifier(&RelativePath::new("index.ts"), ResolvedExtension::Js), "./index.js");
    assert_eq!(
        format_specifier(&RelativePath::new("icons/payments/index.tsx"), ResolvedExtension::Js),
        "./icons/payments/index.js"
    );
}

#[test]
fn format_specifier_ts_keeps_source_extensions_and_preserves_index() {
    assert_eq!(format_specifier(&RelativePath::new("button.ts"), ResolvedExtension::Ts), "./button.ts");
    assert_eq!(format_specifier(&RelativePath::new("button.tsx"), ResolvedExtension::Ts), "./button.tsx");
    assert_eq!(format_specifier(&RelativePath::new("mod.mts"), ResolvedExtension::Ts), "./mod.mts");
    assert_eq!(format_specifier(&RelativePath::new("mod.cts"), ResolvedExtension::Ts), "./mod.cts");
    assert_eq!(
        format_specifier(&RelativePath::new("icons/payments/index.tsx"), ResolvedExtension::Ts),
        "./icons/payments/index.tsx"
    );
}

#[test]
fn declaration_format_splits_values_and_types_and_sorts_files() {
    let files = vec![
        make_file("utils.ts", &[("clamp", ExportKind::Value)]),
        make_file(
            "component.tsx",
            &[("Size", ExportKind::Value), ("CompProps", ExportKind::Type), ("Comp", ExportKind::Value)],
        ),
        make_file("types.ts", &[("ButtonSlots", ExportKind::Type), ("ButtonProps", ExportKind::Type)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));

    assert_eq!(
        barrel.content,
        concat!(
            "export { Comp, Size } from \"./component\";\n",
            "export type { CompProps } from \"./component\";\n",
            "export type { ButtonProps, ButtonSlots } from \"./types\";\n",
            "export { clamp } from \"./utils\";\n",
        )
    );
    assert_eq!(barrel.export_count, 6);
    assert_eq!(barrel.expected_exports, vec!["ButtonProps", "ButtonSlots", "Comp", "CompProps", "Size", "clamp"]);
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn modifier_format_combines_values_and_types_on_one_line() {
    let files = vec![
        make_file(
            "component.tsx",
            &[("Size", ExportKind::Value), ("CompProps", ExportKind::Type), ("Comp", ExportKind::Value)],
        ),
        make_file("interfaces.ts", &[("Foo", ExportKind::Type), ("Baz", ExportKind::Type)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Modifier, ResolvedExtension::None, false));

    assert_eq!(
        barrel.content,
        concat!(
            "export { Comp, type CompProps, Size } from \"./component\";\n",
            "export { type Baz, type Foo } from \"./interfaces\";\n",
        )
    );
    assert_eq!(barrel.export_count, 5);
    assert_eq!(barrel.expected_exports, vec!["Baz", "Comp", "CompProps", "Foo", "Size"]);
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn symbol_sorting_is_case_insensitive_with_case_sensitive_tiebreak() {
    let files = vec![make_file(
        "symbols.ts",
        &[
            ("button", ExportKind::Value),
            ("Beta", ExportKind::Value),
            ("alpha", ExportKind::Value),
            ("Button", ExportKind::Value),
            ("aLpha", ExportKind::Value),
        ],
    )];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));

    assert_eq!(barrel.content, "export { aLpha, alpha, Beta, Button, button } from \"./symbols\";\n");
    assert_eq!(barrel.export_count, 5);
}

#[test]
fn header_option_toggles_generated_banner() {
    let files = vec![make_file("button.ts", &[("Button", ExportKind::Value)])];

    let with_header = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::Js, true));
    assert_eq!(with_header.content, format!("{GENERATED_HEADER}export {{ Button }} from \"./button.js\";\n"));

    let without_header = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::Js, false));
    assert_eq!(without_header.content, "export { Button } from \"./button.js\";\n");
}

#[test]
fn empty_input_and_exportless_files_produce_empty_barrel() {
    let options = opts(TypeFormat::Declaration, ResolvedExtension::None, true);

    let empty = generate_barrel(&[], &options);
    assert_eq!(empty.content, "");
    assert_eq!(empty.export_count, 0);
    assert_eq!(empty.expected_exports, Vec::<String>::new());
    assert_eq!(empty.diagnostics, Vec::<Diagnostic>::new());

    let no_exports = generate_barrel(&[make_file("empty.ts", &[])], &options);
    assert_eq!(no_exports.content, "");
    assert_eq!(no_exports.export_count, 0);
    assert_eq!(no_exports.expected_exports, Vec::<String>::new());
    assert_eq!(no_exports.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn first_file_wins_dedup_and_emits_duplicate_warning_for_unrelated_files() {
    let files = vec![
        make_file("b.ts", &[("Shared", ExportKind::Value), ("OnlyB", ExportKind::Value)]),
        make_file("a.ts", &[("Shared", ExportKind::Value)]),
        make_file("c.ts", &[("Shared", ExportKind::Type)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));

    assert_eq!(barrel.content, concat!("export { Shared } from \"./a\";\n", "export { OnlyB } from \"./b\";\n",));
    assert_eq!(barrel.export_count, 2);
    assert_eq!(barrel.expected_exports, vec!["OnlyB", "Shared"]);
    assert_eq!(barrel.diagnostics.len(), 2);

    assert_eq!(barrel.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(barrel.diagnostics[0].code, "export.duplicate");
    assert_eq!(
        barrel.diagnostics[0].message,
        "Duplicate export \"Shared\" from \"b.ts\", already exported from \"a.ts\""
    );
    assert_eq!(barrel.diagnostics[0].file, Some(Utf8PathBuf::from("/pkg/src/b.ts")));
    assert_eq!(barrel.diagnostics[0].fields.get("symbol").map(String::as_str), Some("Shared"));
    assert_eq!(barrel.diagnostics[0].fields.get("winning").map(String::as_str), Some("a.ts"));
    assert_eq!(barrel.diagnostics[0].fields.get("losing").map(String::as_str), Some("b.ts"));

    assert_eq!(barrel.diagnostics[1].file, Some(Utf8PathBuf::from("/pkg/src/c.ts")));
    assert_eq!(
        barrel.diagnostics[1].message,
        "Duplicate export \"Shared\" from \"c.ts\", already exported from \"a.ts\""
    );
}

fn with_origin(mut file: FileExports, name: &str, module: &str, original: &str) -> FileExports {
    for item in file.exports.iter_mut().filter(|item| item.name == name) {
        item.origin = Some(ExportOrigin { module: Utf8PathBuf::from(module), name: original.to_owned() });
    }
    file
}

#[test]
fn same_original_binding_reached_twice_is_not_a_duplicate_but_a_real_clash_still_warns() {
    let files = vec![
        with_origin(
            make_file("compat.ts", &[("chunk", ExportKind::Value)]),
            "chunk",
            "/pkg/src/array/chunk.ts",
            "chunk",
        ),
        with_origin(
            make_file("array/chunk.ts", &[("chunk", ExportKind::Value)]),
            "chunk",
            "/pkg/src/array/chunk.ts",
            "chunk",
        ),
        with_origin(make_file("lodash.ts", &[("chunk", ExportKind::Value)]), "chunk", "/pkg/src/lodash.ts", "chunk"),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));

    // `array/chunk.ts` sorts first and wins; `compat.ts` re-exports that same binding, so only `lodash.ts` clashes.
    assert_eq!(barrel.content, "export { chunk } from \"./array/chunk\";\n");
    assert_eq!(barrel.diagnostics.len(), 1);
    assert_eq!(barrel.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(barrel.diagnostics[0].code, "export.duplicate");
    assert_eq!(barrel.diagnostics[0].fields.get("winning").map(String::as_str), Some("array/chunk.ts"));
    assert_eq!(barrel.diagnostics[0].fields.get("losing").map(String::as_str), Some("lodash.ts"));

    // An unknown origin never counts as the same binding.
    let unknown = vec![
        make_file("a.ts", &[("Shared", ExportKind::Value)]),
        with_origin(make_file("b.ts", &[("Shared", ExportKind::Value)]), "Shared", "/pkg/src/a.ts", "Shared"),
    ];
    let unknown_barrel = generate_barrel(&unknown, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(unknown_barrel.diagnostics.len(), 1);
    assert_eq!(unknown_barrel.diagnostics[0].code, "export.duplicate");
}

#[test]
fn default_exports_internal_counts_and_omit_names_are_left_out_and_counted() {
    let mut internal = make_file("internal-heavy.ts", &[("Public", ExportKind::Value)]);
    internal.internal_omitted = 3;
    let files = vec![
        make_file(
            "a.ts",
            &[("default", ExportKind::Value), ("legacyHelper", ExportKind::Value), ("keep", ExportKind::Value)],
        ),
        make_file("b.ts", &[("default", ExportKind::Value), ("LegacyType", ExportKind::Type)]),
        internal,
    ];
    let omit = vec!["legacyHelper".to_owned(), "LegacyType".to_owned(), "neverExported".to_owned()];
    let options = GenerateOptions {
        type_format: TypeFormat::Declaration,
        extension: ResolvedExtension::None,
        header: false,
        omit: &omit,
    };

    let barrel = generate_barrel(&files, &options);

    assert_eq!(
        barrel.content,
        concat!("export { keep } from \"./a\";\n", "export { Public } from \"./internal-heavy\";\n")
    );
    assert_eq!(barrel.expected_exports, vec!["Public", "keep"]);
    assert_eq!(
        barrel.omitted,
        BTreeMap::from([(OmitReason::DefaultExport, 2), (OmitReason::Internal, 3), (OmitReason::Configured, 2)])
    );
    assert_eq!(barrel.matched_omit, BTreeSet::from(["LegacyType".to_owned(), "legacyHelper".to_owned()]));
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
}

/// A re-export of `name` from `declaring`, as the analyzer reports it: the origin names the declaring file.
fn reexport(rel: &str, name: &str, declaring: &str) -> FileExports {
    with_origin(make_file(rel, &[(name, ExportKind::Value)]), name, &format!("/pkg/src/{declaring}"), name)
}

/// The declaration of `name` in `rel`.
fn declaration(rel: &str, name: &str) -> FileExports {
    reexport(rel, name, rel)
}

#[test]
fn one_binding_is_emitted_once_from_its_declaring_file_whatever_the_paths() {
    let cases = [
        (
            reexport("components/index.ts", "Button", "components/button.ts"),
            declaration("components/button.ts", "Button"),
        ),
        (
            reexport("icons/index.ts", "VisaIcon", "icons/payments/visa.ts"),
            declaration("icons/payments/visa.ts", "VisaIcon"),
        ),
        (reexport("icons.ts", "VisaIcon", "icons/visa.ts"), declaration("icons/visa.ts", "VisaIcon")),
        (reexport("index.ts", "Helper", "nested/helper.ts"), declaration("nested/helper.ts", "Helper")),
        // Paths that look unrelated are no different: the origin decides.
        (reexport("a.ts", "Shared", "z/deep/shared.ts"), declaration("z/deep/shared.ts", "Shared")),
    ];

    let options = opts(TypeFormat::Declaration, ResolvedExtension::None, false);
    for (reexporting, declaring) in cases {
        let name = reexporting.exports[0].name.clone();
        let spec = format_specifier(&declaring.rel_path, ResolvedExtension::None);
        let barrel = generate_barrel(&[reexporting, declaring], &options);
        assert_eq!(barrel.content, format!("export {{ {name} }} from \"{spec}\";\n"));
        assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
    }
}

#[test]
fn a_reexport_looking_path_with_unknown_origins_is_a_duplicate() {
    let files = vec![
        make_file("components/button.ts", &[("Button", ExportKind::Value)]),
        make_file("components/index.ts", &[("Button", ExportKind::Value)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.content, "export { Button } from \"./components/button\";\n");
    let clashes: Vec<(&str, Option<&str>, Option<&str>)> = barrel
        .diagnostics
        .iter()
        .map(|d| {
            (d.code.as_str(), d.fields.get("winning").map(String::as_str), d.fields.get("losing").map(String::as_str))
        })
        .collect();
    assert_eq!(clashes, vec![("export.duplicate", Some("components/button.ts"), Some("components/index.ts"))]);
}

#[test]
fn a_binding_no_member_declares_is_emitted_from_the_first_file_exporting_it_as_a_value() {
    let mut typed = reexport("a.ts", "Thing", "outside/thing.ts");
    typed.exports[0].kind = ExportKind::Type;
    let files =
        vec![typed, reexport("b.ts", "Thing", "outside/thing.ts"), reexport("c.ts", "Thing", "outside/thing.ts")];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.content, "export { Thing } from \"./b\";\n");
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn a_value_binding_beats_an_earlier_type_binding_and_every_other_binding_reports() {
    let mut typed = declaration("a.ts", "Shared");
    typed.exports[0].kind = ExportKind::Type;
    let mut typed_again = reexport("c.ts", "Shared", "a.ts");
    typed_again.exports[0].kind = ExportKind::Type;
    let files = vec![typed, declaration("b.ts", "Shared"), typed_again, declaration("d.ts", "Shared")];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.content, "export { Shared } from \"./b\";\n");
    let losers: Vec<Option<&str>> =
        barrel.diagnostics.iter().map(|d| d.fields.get("losing").map(String::as_str)).collect();
    assert_eq!(losers, vec![Some("a.ts"), Some("c.ts"), Some("d.ts")]);
}

#[test]
fn sibling_directories_with_shared_string_prefix_still_warn() {
    let files = vec![
        make_file("foo/item.ts", &[("Item", ExportKind::Value)]),
        make_file("foobar/item.ts", &[("Item", ExportKind::Value)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.export_count, 1);
    assert_eq!(barrel.diagnostics.len(), 1);
    assert_eq!(barrel.diagnostics[0].code, "export.duplicate");
    assert_eq!(barrel.diagnostics[0].fields.get("winning").map(String::as_str), Some("foo/item.ts"));
    assert_eq!(barrel.diagnostics[0].fields.get("losing").map(String::as_str), Some("foobar/item.ts"));
}

#[test]
fn root_file_and_unrelated_subdir_file_still_warn() {
    let files = vec![
        make_file("alpha.ts", &[("Config", ExportKind::Value)]),
        make_file("sub/beta.ts", &[("Config", ExportKind::Value)]),
    ];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.export_count, 1);
    assert_eq!(barrel.diagnostics.len(), 1);
    assert_eq!(barrel.diagnostics[0].code, "export.duplicate");
}

#[test]
fn within_file_declaration_merging_keeps_value_without_warning() {
    let files = vec![make_file("merged.ts", &[("Thing", ExportKind::Type), ("Thing", ExportKind::Value)])];

    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.content, "export { Thing } from \"./merged\";\n");
    assert_eq!(barrel.export_count, 1);
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());
}

#[test]
fn same_rel_path_duplicate_and_reversed_declaration_order_and_diagnostic_sorting() {
    // Duplicate FileExports for the same rel_path deduplicates silently without warning.
    let same_path =
        vec![make_file("a.ts", &[("Foo", ExportKind::Value)]), make_file("a.ts", &[("Foo", ExportKind::Value)])];
    let barrel = generate_barrel(&same_path, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(barrel.export_count, 1);
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());

    // The same binding declared in a file that sorts after the re-exporting one is still emitted from the declaration.
    let reversed_cases = [
        (declaration("components/zeta.ts", "Zeta"), reexport("components/index.ts", "Zeta", "components/zeta.ts")),
        (reexport("alpha/helper.ts", "Helper", "index.ts"), declaration("index.ts", "Helper")),
        (
            declaration("icons/arrows/left.ts", "LeftIcon"),
            reexport("icons/index.ts", "LeftIcon", "icons/arrows/left.ts"),
        ),
        (declaration("alpha/visa.ts", "Visa"), reexport("alpha.ts", "Visa", "alpha/visa.ts")),
    ];
    for (first, second) in reversed_cases {
        let declaring =
            if first.exports[0].origin.as_ref().is_some_and(|o| o.module == first.module) { &first } else { &second };
        let spec = format_specifier(&declaring.rel_path, ResolvedExtension::None);
        let name = first.exports[0].name.clone();
        let res = generate_barrel(&[first, second], &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
        assert_eq!(res.content, format!("export {{ {name} }} from \"{spec}\";\n"));
        assert_eq!(res.diagnostics, Vec::<Diagnostic>::new());
    }

    // Diagnostics are sorted deterministically (ASCII message order differs from case-insensitive symbol order).
    let unsorted_dups = vec![
        make_file("a.ts", &[("alpha", ExportKind::Value), ("Beta", ExportKind::Value)]),
        make_file("b.ts", &[("alpha", ExportKind::Value), ("Beta", ExportKind::Value)]),
    ];
    let sorted = generate_barrel(&unsorted_dups, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(sorted.diagnostics.len(), 2);
    assert_eq!(sorted.diagnostics[0].fields.get("symbol").map(String::as_str), Some("Beta"));
    assert_eq!(sorted.diagnostics[1].fields.get("symbol").map(String::as_str), Some("alpha"));
}

#[test]
fn quotes_non_identifier_export_names_in_declaration_and_modifier_formats() {
    let files = vec![make_file(
        "weird.ts",
        &[("foo-bar", ExportKind::Value), ("baz qux", ExportKind::Type), ("normal", ExportKind::Value)],
    )];

    let decl = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(
        decl.content,
        "export { \"foo-bar\", normal } from \"./weird\";\n\
         export type { \"baz qux\" } from \"./weird\";\n"
    );

    let modifier = generate_barrel(&files, &opts(TypeFormat::Modifier, ResolvedExtension::None, false));
    assert_eq!(modifier.content, "export { type \"baz qux\", \"foo-bar\", normal } from \"./weird\";\n");
}

#[test]
fn disambiguates_file_and_directory_index_collision_and_warns_on_same_stem_extensions() {
    let files = vec![
        make_file("foo.ts", &[("FromFile", ExportKind::Value)]),
        make_file("foo/index.ts", &[("FromIndex", ExportKind::Value)]),
    ];
    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(
        barrel.content,
        "export { FromFile } from \"./foo\";\n\
         export { FromIndex } from \"./foo/index\";\n"
    );
    assert_eq!(barrel.diagnostics, Vec::<Diagnostic>::new());

    // Distinct files mapping to the exact same specifier emit export.specifier-collision.
    let colliding = vec![
        make_file("dup.ts", &[("FromTs", ExportKind::Value)]),
        make_file("dup.tsx", &[("FromTsx", ExportKind::Value)]),
    ];
    let collision_barrel = generate_barrel(&colliding, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(collision_barrel.diagnostics.len(), 1);
    assert_eq!(collision_barrel.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(collision_barrel.diagnostics[0].code, "export.specifier-collision");
    assert_eq!(collision_barrel.diagnostics[0].fields.get("specifier").map(String::as_str), Some("./dup"));
    assert_eq!(collision_barrel.diagnostics[0].fields.get("first").map(String::as_str), Some("dup.ts"));
    assert_eq!(collision_barrel.diagnostics[0].fields.get("second").map(String::as_str), Some("dup.tsx"));
}

#[test]
fn value_export_supersedes_earlier_type_only_export_and_warns_even_in_reexport_chain() {
    let files = vec![
        make_file("a.ts", &[("Thing", ExportKind::Type), ("OnlyType", ExportKind::Type)]),
        make_file("b.ts", &[("Thing", ExportKind::Value)]),
    ];
    let barrel = generate_barrel(&files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(
        barrel.content,
        "export type { OnlyType } from \"./a\";\n\
         export { Thing } from \"./b\";\n"
    );
    assert_eq!(barrel.export_count, 2);
    assert_eq!(barrel.diagnostics.len(), 1);
    assert_eq!(barrel.diagnostics[0].code, "export.duplicate");
    assert_eq!(barrel.diagnostics[0].fields.get("winning").map(String::as_str), Some("b.ts"));
    assert_eq!(barrel.diagnostics[0].fields.get("losing").map(String::as_str), Some("a.ts"));

    // Even in a re-export chain, a Type-vs-Value upgrade emits a warning and preserves the Value.
    let chain_files = vec![
        make_file("components/a.ts", &[("Comp", ExportKind::Type)]),
        make_file("components/index.ts", &[("Comp", ExportKind::Value)]),
    ];
    let chain_barrel = generate_barrel(&chain_files, &opts(TypeFormat::Declaration, ResolvedExtension::None, false));
    assert_eq!(chain_barrel.content, "export { Comp } from \"./components\";\n");
    assert_eq!(chain_barrel.diagnostics.len(), 1);
    assert_eq!(chain_barrel.diagnostics[0].code, "export.duplicate");
}

#[test]
fn exports_name_the_member_file_each_barrel_line_reexports_from() {
    let origin = |module: &str, name: &str| {
        Some(ExportOrigin { module: Utf8PathBuf::from(format!("/pkg/src/{module}")), name: name.to_owned() })
    };
    let item = |name: &str, kind, origin| ExportItem { name: name.to_owned(), kind, origin };
    let mut declares = make_file("a.ts", &[]);
    declares.exports = vec![item("Button", ExportKind::Value, origin("a.ts", "Button"))];
    let mut reexports = make_file("b.ts", &[]);
    reexports.exports = vec![
        item("Button", ExportKind::Value, origin("a.ts", "Button")),
        item("Props", ExportKind::Type, origin("b.ts", "Props")),
        item("default", ExportKind::Value, origin("b.ts", "default")),
    ];
    let mut renamed = make_file("c.ts", &[]);
    renamed.exports = vec![item("answer", ExportKind::Value, origin("c.ts", "inner"))];

    let barrel = generate_barrel(
        &[declares, reexports, renamed],
        &opts(TypeFormat::Declaration, ResolvedExtension::None, false),
    );

    let export = |name: &str, kind, file: &str| BarrelExport {
        name: name.to_owned(),
        kind,
        file: Utf8PathBuf::from(format!("/pkg/src/{file}")),
    };
    assert_eq!(
        barrel.exports,
        vec![
            export("Button", ExportKind::Value, "a.ts"),
            export("Props", ExportKind::Type, "b.ts"),
            export("answer", ExportKind::Value, "c.ts"),
        ]
    );
    assert_eq!(
        barrel.content,
        "export { Button } from \"./a\";\nexport type { Props } from \"./b\";\nexport { answer } from \"./c\";\n"
    );
}

#[test]
fn exports_are_empty_when_the_barrel_is() {
    let barrel = generate_barrel(&[], &opts(TypeFormat::Declaration, ResolvedExtension::None, true));
    assert_eq!(barrel.exports, Vec::new());
}
