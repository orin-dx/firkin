import { defineConfig } from "tsdown";

export default defineConfig({
  entry: ["src/index.ts", "src/vite-plugin.ts", "src/rolldown-plugin.ts", "src/vitest-plugin.ts"],
  format: ["esm"],
  dts: true,
  clean: true,
  fixedExtension: false,
  deps: {
    neverBundle: ["vite", "rolldown"],
  },
});
