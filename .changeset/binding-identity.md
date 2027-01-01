---
"cargo/orin-firkin": minor
---

**Barrels now follow each export to the declaration it names:** a name re-exported by several files is emitted once, from the file that declares it and with its declared kind, so a type re-exported without `type` stays `export type` and the barrel passes `isolatedModules`.

- Files that re-export the same declaration, through `export { ... } from`, `import` then `export`, or `export *`, no longer raise `export.duplicate`, however their paths look.
- A real clash is still reported for every file that loses, including clashes between an `index` file and its siblings, which the old path-based check hid.
- A name two `export *` statements of one file bring in from different declarations is left out of that file, as JavaScript does, and warns `export.duplicate` on it with `first` and `second` fields. A named re-export of the name picks one and shadows both stars.
- Library: `FileExports` gains `module`, the canonical path `ExportOrigin::module` names the file by.
