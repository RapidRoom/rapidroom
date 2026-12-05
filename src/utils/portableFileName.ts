const RESERVED_WINDOWS_NAME = /^(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])$/i;
const MAX_STEM_BYTES = 200;
const encoder = new TextEncoder();

const truncateBytes = (value: string, maxBytes: number) => {
  let out = '';
  let used = 0;
  for (const char of value) {
    used += encoder.encode(char).length;
    if (used > maxBytes) break;
    out += char;
  }
  return out;
};

/** A file name stem that is valid on Windows, SMB shares and Unix; '' when nothing usable is left. */
export const portableFileStem = (name: string): string => {
  const trimmed = name.replace(/[<>:"/\\|?*\p{Cc}]/gu, '_').replace(/^[\s.]+|[\s.]+$/g, '');
  if (!trimmed) return '';
  const safe = RESERVED_WINDOWS_NAME.test(trimmed.split('.')[0].trimEnd()) ? `_${trimmed}` : trimmed;
  return truncateBytes(safe, MAX_STEM_BYTES).replace(/[\s.]+$/g, '');
};
