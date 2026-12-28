import type { ComponentValue } from "./types";
import type { Vec } from "./viewportMath";

function distances(value: unknown, fallback: number): Vec | null {
  if (value === undefined) return [fallback, fallback, fallback];
  if (!Array.isArray(value) || value.length !== 3 || !value.every((n) => Number.isFinite(n) && n >= 0)) return null;
  return value as Vec;
}

// Compact scenes omit defaults. Distances are in entity-local metres, so
// construct both boxes here before the viewport applies the full world matrix.
export function bakedLightBounds(component: ComponentValue) {
  const half = distances(component.half_extents, 1);
  const negative = distances(component.feather_min, 0.1);
  const positive = distances(component.feather_max, 0.1);
  if (!half || !negative || !positive || half.includes(0)) return null;
  const outer = { min: half.map((h) => -h) as Vec, max: half };
  // Hard faces coincide with the outer box. Touching or overlapping feathers
  // leave no finite volume at full strength, even when only one axis collapses.
  const feathered = negative.some((n, i) => n > 0 || positive[i] > 0);
  const hasCore = half.every((h, i) => Math.fround(negative[i] + positive[i]) < Math.fround(2 * h));
  const core = feathered && hasCore ? {
    min: half.map((h, i) => -h + negative[i]) as Vec,
    max: half.map((h, i) => h - positive[i]) as Vec,
  } : null;
  return { outer, core };
}
