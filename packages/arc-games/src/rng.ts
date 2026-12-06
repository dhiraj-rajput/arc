/** Seeded PRNG (mulberry32). The whole generator state is one uint32 kept inside game state. */

export function seedRng(seed: number): number {
  return seed >>> 0;
}

/** Returns a value in [0, 1) and the next generator state. */
export function nextRandom(rng: number): [value: number, next: number] {
  const next = (rng + 0x6d2b79f5) >>> 0;
  let t = next;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return [((t ^ (t >>> 14)) >>> 0) / 0x100000000, next];
}

/** Returns an integer in [0, bound) and the next generator state. */
export function nextInt(rng: number, bound: number): [value: number, next: number] {
  const [value, next] = nextRandom(rng);
  return [Math.floor(value * bound), next];
}
