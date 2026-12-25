// Text for people, in the browser's locale.

const UNITS = ['bytes', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];

/** 1536 → "1.5 KiB". */
export function bytes(value: number, locale?: string) {
  if (!Number.isFinite(value) || value < 0) return '—';
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  // 1023.96 KiB would be written as 1,024.
  if (unit && Math.round(value) >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit++;
  }
  const digits = unit && value < 100 ? 1 : 0;
  const text = value.toLocaleString(locale, { maximumFractionDigits: digits });
  return `${text} ${unit === 0 && value === 1 ? 'byte' : UNITS[unit]}`;
}

/** The two largest parts of a duration: "3 d 4 h", "2 min 5 s", "250 ms". */
export function duration(ms: number) {
  if (!Number.isFinite(ms) || ms < 0) return '—';
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const seconds = Math.floor(ms / 1000);
  const parts: [number, string][] = [
    [Math.floor(seconds / 86400), 'd'],
    [Math.floor(seconds / 3600) % 24, 'h'],
    [Math.floor(seconds / 60) % 60, 'min'],
    [seconds % 60, 's'],
  ];
  const first = parts.findIndex(([count]) => count > 0);
  return parts
    .slice(first, first + 2)
    .filter(([count]) => count > 0)
    .map(([count, unit]) => `${count} ${unit}`)
    .join(' ');
}

const STEPS: [number, Intl.RelativeTimeFormatUnit][] = [
  [60, 'second'],
  [60, 'minute'],
  [24, 'hour'],
  [7, 'day'],
];

/** "5 minutes ago". From four weeks on it is a date. */
export function relativeTime(
  time: Date | number,
  now: Date | number = Date.now(),
  locale?: string,
) {
  let value = (Number(time) - Number(now)) / 1000;
  if (!Number.isFinite(value)) return '—';
  if (Math.abs(value) >= 28 * 86400) return date(time, locale);
  const format = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
  if (Math.abs(value) < 5) return format.format(0, 'second');
  for (const [size, unit] of STEPS) {
    if (Math.abs(Math.round(value)) < size)
      return format.format(Math.round(value), unit);
    value /= size;
  }
  return format.format(Math.round(value), 'week');
}

function written(
  time: Date | number,
  locale: string | undefined,
  style: Intl.DateTimeFormatOptions,
) {
  return Number.isFinite(Number(time))
    ? new Intl.DateTimeFormat(locale, style).format(time)
    : '—';
}
export const date = (time: Date | number, locale?: string) =>
  written(time, locale, { dateStyle: 'medium' });
export const dateTime = (time: Date | number, locale?: string) =>
  written(time, locale, { dateStyle: 'medium', timeStyle: 'short' });

// Controls, the marks that turn text around, and characters that are not seen.
const HIDDEN =
  /[\p{Cc}\u061c\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]+/gu;

/**
 * One line of text from a server, a file name for example. Line ends and tabs
 * become spaces; other control characters and bidi marks go.
 */
export function plain(text: string, limit = 1000) {
  const clean = text
    .slice(0, limit * 4)
    .replace(/[\t\n\r\u2028\u2029]+/g, ' ')
    .replace(HIDDEN, '');
  const letters = [...clean];
  return letters.length > limit
    ? `${letters.slice(0, limit - 1).join('')}…`
    : clean;
}
