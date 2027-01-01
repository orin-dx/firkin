// `left` and `right` both reach `shapes`: the same bindings twice, so not ambiguous.
export * from "./left";
export * from "./right";
// `red` and `blue` declare different `color` bindings: ECMA-262 leaves `color` out of this module. tsc reports the
// ambiguity instead and then resolves to the first star.
export * from "./internal/red";
// @ts-expect-error TS2308: tsc rejects an ambiguous star name that ECMA-262 silently leaves out.
export * from "./internal/blue";
