<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/orin-dx/firkin/main/assets/brand/hero-dark.png">
    <img src="https://raw.githubusercontent.com/orin-dx/firkin/main/assets/brand/hero-light.png" alt="firkin, an Orin DX tool" width="360">
  </picture>
</p>

# @orin-dx/firkin

Fast, tsconfig-aware TypeScript barrel generator written in Rust on [OXC](https://oxc.rs). Part of [Orin DX](https://orin-dx.com).

`@orin-dx/firkin` bundles both the native `firkin` CLI binary and NAPI-RS bindings for Vite and Rolldown plugins — zero Node or TypeScript runtime dependency for barrel generation.

## Install

```bash
npm install -D @orin-dx/firkin
# or
pnpm add -D @orin-dx/firkin
```

Prebuilt native binaries and addons are installed automatically via `optionalDependencies` for macOS (`arm64`, `x64`) and Linux glibc (`x64`, `arm64`).

## CLI quick start

Zero config works on any TypeScript project with a `tsconfig.json`:

```bash
npx firkin                    # generate barrels (shorthand for `firkin generate`)
npx firkin verify             # CI gate: exit 1 with diff if any barrel is stale
npx firkin explain            # show what was derived from tsconfig, and why
npx firkin explain src/foo.ts # why one file is included or excluded
npx firkin init               # minimal interactive setup (or `firkin init --yes`)
npx firkin watch              # regenerate on save using a shared in-memory cache
npx firkin --workspace        # run every package in a moon/pnpm monorepo in one process
```

## Vite plugin

```ts
// vite.config.ts
import { defineConfig } from "vite";
import { firkinPlugin } from "@orin-dx/firkin/vite-plugin";

export default defineConfig({
  plugins: [firkinPlugin()],
  build: { lib: { entry: "src/index.ts" } },
});
```

## Rolldown plugin

```ts
// rolldown.config.ts
import { defineConfig } from "rolldown";
import { firkinRolldownPlugin } from "@orin-dx/firkin/rolldown-plugin";

export default defineConfig({
  input: "src/index.ts",
  plugins: [firkinRolldownPlugin()],
});
```

## Documentation

Full guide, benchmarks, and configuration reference live in the repository: [github.com/orin-dx/firkin](https://github.com/orin-dx/firkin).

## License

MIT.
