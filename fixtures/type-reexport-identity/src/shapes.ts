export interface Point {
  x: number;
  y: number;
}

export type Shape = { kind: "circle" | "square"; at: Point };

export const origin: Point = { x: 0, y: 0 };

export function area(shape: Shape): number {
  return shape.kind === "circle" ? Math.PI : 1;
}
