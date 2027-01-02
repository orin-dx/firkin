use oxc_allocator::Allocator;
use oxc_span::SourceType;

use super::top_level_effect;
use crate::analyzer::parse::parse_module;
use crate::types::LoadEffect;

const NONE: Option<LoadEffect> = None;
const POSSIBLE: Option<LoadEffect> = Some(LoadEffect::Possible);
const CERTAIN: Option<LoadEffect> = Some(LoadEffect::Certain);

fn classify(source: &str) -> Option<LoadEffect> {
    let allocator = Allocator::default();
    let ret = parse_module(&allocator, source, SourceType::ts());
    assert_eq!(ret.diagnostics.len(), 0, "fixture must parse: {source}");
    top_level_effect(&ret.program.body)
}

fn assert_each(expected: Option<LoadEffect>, sources: &[&str]) {
    let wrong: Vec<(&str, Option<LoadEffect>)> =
        sources.iter().map(|source| (*source, classify(source))).filter(|(_, got)| *got != expected).collect();
    assert_eq!(wrong, Vec::new(), "expected {expected:?}");
}

#[test]
fn imports_with_bindings_and_type_imports_are_free() {
    assert_each(
        NONE,
        &[
            "import { a } from \"./a\";",
            "import a from \"./a\";",
            "import * as ns from \"./a\";",
            "import type { T } from \"./t\";",
            "import x = Foo.Bar;",
        ],
    );
}

#[test]
fn side_effect_only_imports_count() {
    assert_each(CERTAIN, &["import \"./polyfill\";", "import \"./styles.css\";", "import {} from \"./a\";"]);
}

#[test]
fn exports_and_re_exports_are_free() {
    assert_each(
        NONE,
        &[
            "export { a } from \"./a\";",
            "export * from \"./a\";",
            "export * as ns from \"./a\";",
            "const a = 1; export { a };",
            "export type { T } from \"./t\";",
            "export {};",
            "export as namespace Lib;",
        ],
    );
}

#[test]
fn function_class_enum_and_type_declarations_are_free() {
    assert_each(
        NONE,
        &[
            "function f() { console.log(1); }",
            "export function f() {}",
            "export default function () {}",
            "export class A { method() { sideEffect(); } value = sideEffect(); }",
            "export default class {}",
            "class B extends A {}",
            "export enum E { A, B }",
            "export type T = string;",
            "export interface I { a: string }",
            "export default interface I {}",
            "declare const x: number;",
            "declare function g(): void;",
            "declare class C { static x: number }",
            "declare global { interface Window { a: string } }",
            "declare module \"m\" { export const a: string; }",
            "export namespace N { export type T = string; }",
            "namespace M { export const a = 1; export function f() {} }",
            ";",
        ],
    );
}

#[test]
fn classes_that_run_code_when_defined_count() {
    assert_each(
        CERTAIN,
        &[
            "class A { static { register(); } }",
            "@decorate class A {}",
            "class A { @decorate method() {} }",
            "class A { @decorate field = 1; }",
            "export default @decorate class {}",
        ],
    );
    assert_each(
        POSSIBLE,
        &[
            "class A { static x = register(); }",
            "class A { static accessor x = register(); }",
            "class A extends mixin(Base) {}",
            "export const A = class { static { register(); } };",
        ],
    );
}

#[test]
fn bindings_with_pure_initializers_are_free() {
    assert_each(
        NONE,
        &[
            "export const a = 1;",
            "let b;",
            "const s = \"x\", n = null, t = true, big = 1n, re = /x/;",
            "export const neg = -1;",
            "export const tpl = `a${1}`;",
            "export const f = () => sideEffect();",
            "export const g = function () { sideEffect(); };",
            "export const alias = other;",
            "export const obj = { a: 1, b: [1, 2], c() {}, [\"d\"]: 2 } as const;",
            "export const arr = [1, , 2] satisfies number[];",
            "export const p = /* @__PURE__ */ create(1);",
            "export const q = /* #__PURE__ */ new Map();",
            "var v = 1;",
            "export default 42;",
            "export default () => {};",
        ],
    );
}

#[test]
fn bindings_with_effectful_initializers_are_possible_effects() {
    assert_each(
        POSSIBLE,
        &[
            "export const a = create();",
            "export const m = new Map();",
            "export const r = obj.prop;",
            "export const { a, b } = obj;",
            "export const [x] = list;",
            "export const s = { ...other };",
            "export const arr = [...other];",
            "export const p = /* @__PURE__ */ create(sideEffect());",
            "export const k = { [key()]: 1 };",
            "export const d = delete obj.a;",
            "export const tpl = `a${f()}`;",
            "export default create();",
            "export = create();",
            "namespace N { export const a = create(); }",
        ],
    );
}

#[test]
fn other_top_level_statements_are_certain_effects() {
    assert_each(
        CERTAIN,
        &[
            "namespace N { register(); }",
            "using res = open();",
            "register();",
            "window.foo = 1;",
            "globalThis.x ??= {};",
            "if (typeof window !== \"undefined\") {}",
            "for (const a of list) {}",
            "{ const a = 1; }",
            "try {} catch {}",
            "throw new Error(\"x\");",
        ],
    );
}

#[test]
fn the_strongest_statement_effect_marks_the_module() {
    assert_eq!(classify("export const a = 1;\nexport function f() {}\n"), NONE);
    assert_eq!(classify("export const a = create();\nexport function f() {}\n"), POSSIBLE);
    assert_eq!(classify("export const a = create();\nregister();\nexport const b = 1;\n"), CERTAIN);
}
