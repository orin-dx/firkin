// A named re-export shadows a star export of the same name, so `color` here is `blue`'s binding.
export * from "./internal/red";
export { color } from "./internal/blue";
