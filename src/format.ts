const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

/** Human size, decimal units like Finder/DaisyDisk (1 GB = 1e9 B). */
export function formatBytes(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit++;
  }
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 1;
  return `${value.toFixed(digits)} ${UNITS[unit]}`;
}

/** Split into [number, unit] for styled rendering. */
export function formatBytesParts(bytes: number): [string, string] {
  const s = formatBytes(bytes);
  const i = s.indexOf(" ");
  return [s.slice(0, i), s.slice(i + 1)];
}

export function formatCount(n: number): string {
  return n.toLocaleString("en-US");
}
