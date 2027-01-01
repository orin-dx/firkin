export interface Point {
  x: number;
  y: number;
}

export type Shape = { kind: "circle" | "square"; at: Point };

export const origin: Point = { x: 0, y: 0 };

// An interface merged with a value is a value.
export interface Both {
  n: number;
}
export const Both: Both = { n: 1 };
