# Security policy

## Reporting a vulnerability

Report privately through GitHub: [github.com/orin-dx/firkin/security/advisories/new](https://github.com/orin-dx/firkin/security/advisories/new). Do not open a public issue for a vulnerability. Expect an acknowledgement within a few days.

## What is in scope

firkin parses TypeScript source with [OXC](https://oxc.rs), reads `tsconfig.json` and `package.json`, and writes files. It is designed to run against codebases the operator did not write, in CI and from coding agents.

- **Parsing untrusted source.** A crafted file that crashes, hangs or exhausts memory in the parser or analyzer.
- **Path handling.** Any way a crafted path, symlink, tsconfig `extends`, `include` pattern or entry path makes firkin read or write outside the project root.
- **Writes.** A crafted configuration or source tree that causes firkin to overwrite a file it should not. firkin writes only the barrel files named by its entries.
- **Config loading.** firkin never executes JavaScript or TypeScript configuration. Any path by which it does is a vulnerability.
- **Output consumed by an agent.** A crafted source file that manipulates firkin's output to mislead the agent reading it.
- **The npm package.** The platform loader, the Vite and Rolldown plugins, and the native addon.

## Supported versions

The `firkin` crate and the `@orin-dx/firkin` packages are published from this repository. Security fixes land on `main` first and ship in the next release; only the latest release is supported.
