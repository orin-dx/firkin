// A type re-exported without `type`. Legal without `isolatedModules`; the barrel must still take `Shape` from the
// declaring file, as a type.
export { Shape } from "./shapes";
