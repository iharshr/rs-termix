// Permission bits as a grid: true, false, or undefined where a selection differs.
export type Bits = (boolean | undefined)[];

/** From set-user-ID (0o4000) down to "others may execute" (0o1). */
export const BITS = Array.from({ length: 12 }, (_, i) => 0o4000 >> i);

export function common(modes: (number | null | undefined)[]): Bits {
  return BITS.map((bit) => {
    const set = modes.map((mode) =>
      mode == null ? undefined : !!(mode & bit),
    );
    return set.every((value) => value === set[0]) ? set[0] : undefined;
  });
}
export const bitsOf = (mode: number): Bits => BITS.map((b) => !!(mode & b));

/** Three or four octal digits, or nothing while a bit is undetermined. */
export function octal(bits: Bits) {
  if (bits.includes(undefined)) return '';
  const mode = BITS.reduce((sum, bit, i) => sum + (bits[i] ? bit : 0), 0);
  return mode.toString(8).padStart(3, '0');
}
export const parseOctal = (text: string) =>
  /^[0-7]{3,4}$/.test(text) ? parseInt(text, 8) : undefined;

/** The mode of one item: undetermined bits stay as they are. */
export function apply(bits: Bits, mode: number) {
  return BITS.reduce(
    (result, bit, i) =>
      bits[i] === undefined ? result : bits[i] ? result | bit : result & ~bit,
    mode & 0o7777,
  );
}
