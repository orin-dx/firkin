import { defineConfig } from "tsdown";

export default defineConfig({
  entry: ["src/index.ts", "src/vite-plugin.ts", "src/rolldown-plugin.ts"],
  format: ["esm"],
  dts: true,
  clean: true,
  external: ["vite", "rolldown"],
});
