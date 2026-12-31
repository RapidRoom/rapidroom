// Card import presets and the default selection of card photos (issue #646).
// Preset fields follow RapidReady's import profiles (destination, folder pattern, rename
// template); adapted for RapidRoom's import settings.

export interface ImportOptions {
  filenameTemplate: string;
  organizeByDate: boolean;
  dateFolderFormat: string;
  deleteAfterImport: boolean;
}

// "Delete after import" is never saved in a preset: it trashes card files, so it is chosen for each
// import and a preset picked automatically on card insert can't turn it on.
export interface ImportPreset extends ImportOptions {
  name: string;
  destination: string;
}

export const DEFAULT_IMPORT_OPTIONS: ImportOptions = {
  filenameTemplate: '{original_filename}',
  organizeByDate: true,
  dateFolderFormat: 'YYYY/MM-DD',
  deleteAfterImport: false,
};

export interface CardPhoto {
  path: string;
  size: number;
  kind: 'raw' | 'image' | 'video';
}

/** What an import leaves on the card. */
export interface StaysOnCard {
  proxies: number;
  others: Array<{ name: string; count: number }>;
  unreadable: string[];
}

export interface CardContents {
  photos: CardPhoto[];
  stays: StaysOnCard;
}

export interface ImportCheck {
  path: string;
  archivedAs: string | null;
}

const sameName = (a: string, b: string) => a.trim().toLocaleLowerCase() === b.trim().toLocaleLowerCase();

/** Presets as saved in settings; anything malformed is dropped rather than trusted. */
export function readPresets(raw: unknown): ImportPreset[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((item): ImportPreset[] => {
    if (!item || typeof item !== 'object') return [];
    const p = item as Record<string, unknown>;
    if (typeof p.name !== 'string' || !p.name.trim() || typeof p.destination !== 'string') return [];
    return [
      {
        name: p.name.trim(),
        destination: p.destination,
        filenameTemplate:
          typeof p.filenameTemplate === 'string' && p.filenameTemplate.trim()
            ? p.filenameTemplate
            : DEFAULT_IMPORT_OPTIONS.filenameTemplate,
        organizeByDate:
          typeof p.organizeByDate === 'boolean' ? p.organizeByDate : DEFAULT_IMPORT_OPTIONS.organizeByDate,
        dateFolderFormat:
          typeof p.dateFolderFormat === 'string' && p.dateFolderFormat.trim()
            ? p.dateFolderFormat
            : DEFAULT_IMPORT_OPTIONS.dateFolderFormat,
        deleteAfterImport: false,
      },
    ];
  });
}

/** Adds a preset, replacing one with the same name (case-insensitive); keeps the list sorted. */
export function savePreset(presets: ImportPreset[], preset: ImportPreset): ImportPreset[] {
  const named = { ...preset, name: preset.name.trim(), deleteAfterImport: false };
  return [...presets.filter((p) => !sameName(p.name, named.name)), named].sort((a, b) => a.name.localeCompare(b.name));
}

export function deletePreset(presets: ImportPreset[], name: string): ImportPreset[] {
  return presets.filter((p) => !sameName(p.name, name));
}

/** Photos ticked by default: everything not imported before. */
export function defaultSelection(photos: CardPhoto[], checks: ImportCheck[]): Set<string> {
  const imported = new Set(checks.filter((c) => c.archivedAs).map((c) => c.path));
  return new Set(photos.map((p) => p.path).filter((path) => !imported.has(path)));
}

export type CardFileKind = CardPhoto['kind'];

export const CARD_FILE_KINDS: CardFileKind[] = ['raw', 'image', 'video'];

/** What the pictures on the card are, for the file type buttons: `JPEG`, or `HEIF, JPEG`. */
export function imageTypes(files: CardPhoto[]): string {
  const names: Record<string, string> = { JPG: 'JPEG', HIF: 'HEIF', HEIC: 'HEIF', TIF: 'TIFF' };
  const types = files
    .filter((file) => file.kind === 'image')
    .map((file) => file.path.slice(file.path.lastIndexOf('.') + 1).toUpperCase());
  return [...new Set(types.map((type) => names[type] ?? type))].sort().join(', ');
}

/** A destination on the card itself would write to the card. */
export function isInside(path: string, root: string): boolean {
  const trim = (p: string) => p.replace(/[\\/]+$/, '');
  const a = trim(path);
  const b = trim(root);
  return a === b || a.startsWith(`${b}/`) || a.startsWith(`${b}\\`);
}
