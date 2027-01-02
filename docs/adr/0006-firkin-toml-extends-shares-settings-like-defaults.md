# 6. `firkin.toml` `extends` shares settings the way `[defaults]` does

**Status:** Proposed **Date:** 2027-01-01

## Context

`extends` in `firkin.toml` is modeled on tsconfig `extends`: a path or a list, resolved against the declaring file, later entries over earlier ones, keys and lists replaced whole. tsconfig also resolves every path option in a base against that base, lets a base set anything, and accepts package specifiers. Copying those three parts would give a base file different meanings from the workspace `[defaults]` table it sits next to in the precedence order.

## Decision

An extended file is a portable `[defaults]` table.

- **Paths inside a base are project-relative.** `tsconfig` and `exclude` in a base mean what they mean in the project file and in `[defaults]`: relative to the project root. A base saying `tsconfig = "tsconfig.build.json"` picks each project's own build tsconfig.
- **A base holds only shared settings and `extends`.** `entries`, `[entry.*]`, `skip`, `enabled`, `[workspace]` and `[defaults]` in a base are `firkin::config::invalid`. Entries name files of one project, so a base that sets them would collide across every project extending it.
- **Only `./` and `../` paths.** A bare or absolute specifier is `firkin::config::invalid`, which leaves package specifiers (`@org/firkin-config`) open without changing what an existing file means.

## Consequences

- One rule for every shared layer: a value means the same whether it sits in the project file, a base or `[defaults]`.
- A base cannot point at a tsconfig next to itself. A shared tsconfig goes through tsconfig's own `extends`, which firkin already follows.
- Moving a base file changes no setting's meaning, only the `extends` path that names it.
- `omit` names from a base are not checked per project, as with `[defaults]`: a shared list says nothing about one project's spelling.

## Alternatives considered

- **Resolve base paths against the base, as tsconfig does.** Rejected: `[defaults]` already resolves against each project, and two rules for the same keys in adjacent layers would surprise more than a departure from tsconfig.
- **Allow `[entries]` in a base.** Rejected: every project extending the base would plan the same output paths, and `skip` and `[entry.*]` would be checked against entries the base does not know.
