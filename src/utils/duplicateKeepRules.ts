// Picks which copy of a set of byte-identical files to keep. Pure, so the duplicate finder,
// its tests and any later caller agree. The rule set (preferred folders, format, date as a
// tie-breaker) follows Lap's duplicate finder (julyx10/lap, GPL-3.0-or-later).

export type KeepRuleId = 'preferredFolder' | 'format' | 'modified' | 'shortestPath';

export type KeepRule =
  | { id: 'preferredFolder' }
  | { id: 'format'; prefer: 'raw' | 'jpeg' }
  | { id: 'modified'; prefer: 'older' | 'newer' }
  | { id: 'shortestPath' };

export interface KeepRuleSettings {
  rules: KeepRule[];
  /** Earlier folders win. */
  preferredFolders: string[];
}

export interface KeepCandidate {
  path: string;
  /** Seconds since the epoch; 0 or less when unknown. */
  modified: number;
  isRaw: boolean;
  /** Has edits, a rating, a pick flag, a colour label or tags. */
  worked: boolean;
}

export interface WorkedInfo {
  is_edited?: boolean;
  rating?: number;
  flag?: string | null;
  tags?: Array<string> | null;
}

export const DEFAULT_KEEP_RULES: KeepRuleSettings = {
  rules: [{ id: 'preferredFolder' }, { id: 'modified', prefer: 'older' }, { id: 'shortestPath' }],
  preferredFolders: [],
};

export const ALL_KEEP_RULE_IDS: KeepRuleId[] = ['preferredFolder', 'format', 'modified', 'shortestPath'];

export function defaultRule(id: KeepRuleId): KeepRule {
  switch (id) {
    case 'format':
      return { id, prefer: 'raw' };
    case 'modified':
      return { id, prefer: 'older' };
    default:
      return { id };
  }
}

/** Reads saved settings defensively: unknown rules are dropped, each rule appears once. */
export function normalizeKeepRules(value: unknown): KeepRuleSettings {
  if (!value || typeof value !== 'object') return DEFAULT_KEEP_RULES;
  const raw = value as { rules?: unknown; preferredFolders?: unknown };
  const seen = new Set<KeepRuleId>();
  const rules: KeepRule[] = [];
  for (const item of Array.isArray(raw.rules) ? raw.rules : []) {
    const id = (item as { id?: unknown })?.id;
    if (typeof id !== 'string' || !ALL_KEEP_RULE_IDS.includes(id as KeepRuleId) || seen.has(id as KeepRuleId)) {
      continue;
    }
    seen.add(id as KeepRuleId);
    const prefer = (item as { prefer?: unknown }).prefer;
    const rule = defaultRule(id as KeepRuleId);
    if (rule.id === 'format' && (prefer === 'raw' || prefer === 'jpeg')) rule.prefer = prefer;
    if (rule.id === 'modified' && (prefer === 'older' || prefer === 'newer')) rule.prefer = prefer;
    rules.push(rule);
  }
  const preferredFolders = Array.isArray(raw.preferredFolders)
    ? raw.preferredFolders.filter((folder): folder is string => typeof folder === 'string' && folder.length > 0)
    : [];
  return { rules, preferredFolders };
}

export function isWorked(info: WorkedInfo | undefined, rating?: number): boolean {
  if (!info) return (rating ?? 0) > 0;
  return (
    Boolean(info.is_edited) || (rating ?? info.rating ?? 0) > 0 || info.flag === 'pick' || (info.tags ?? []).length > 0
  );
}

const normalizePath = (path: string) => path.replace(/\\/g, '/');

/** True when `path` is inside `folder` (on a `/` boundary, never a sibling with a longer name). */
export function isInFolder(path: string, folder: string): boolean {
  const base = normalizePath(folder).replace(/\/+$/, '');
  if (!base) return false;
  return normalizePath(path).startsWith(`${base}/`);
}

const JPEG_EXTENSIONS = new Set(['jpg', 'jpeg', 'jpe', 'jfif']);

const isJpeg = (path: string) => JPEG_EXTENSIONS.has(path.split('.').pop()?.toLowerCase() ?? '');

/** A lower score is better; `null` means unknown, which ranks after every known value. */
function score(rule: KeepRule, candidate: KeepCandidate, preferredFolders: string[]): number | null {
  switch (rule.id) {
    case 'preferredFolder': {
      const index = preferredFolders.findIndex((folder) => isInFolder(candidate.path, folder));
      return index === -1 ? preferredFolders.length : index;
    }
    case 'format': {
      const matches = rule.prefer === 'raw' ? candidate.isRaw : isJpeg(candidate.path);
      return matches ? 0 : 1;
    }
    case 'modified':
      if (candidate.modified <= 0) return null;
      return rule.prefer === 'older' ? candidate.modified : -candidate.modified;
    case 'shortestPath':
      return candidate.path.length;
  }
}

function keepBest(candidates: KeepCandidate[], scoreOf: (candidate: KeepCandidate) => number | null) {
  const scored = candidates.map((candidate) => ({ candidate, value: scoreOf(candidate) }));
  const known = scored.filter((entry) => entry.value !== null) as Array<{ candidate: KeepCandidate; value: number }>;
  if (known.length === 0) return candidates;
  const best = Math.min(...known.map((entry) => entry.value));
  return known.filter((entry) => entry.value === best).map((entry) => entry.candidate);
}

/**
 * Returns the path of the copy to keep. A copy the user worked on always beats an untouched one;
 * then each rule, in order, narrows the field; a remaining tie goes to the smallest path.
 */
export function chooseKeeper(candidates: KeepCandidate[], settings: KeepRuleSettings): string {
  if (candidates.length === 0) throw new Error('chooseKeeper needs at least one candidate');
  let field = candidates.some((candidate) => candidate.worked)
    ? candidates.filter((candidate) => candidate.worked)
    : candidates;
  for (const rule of settings.rules) {
    if (field.length === 1) break;
    field = keepBest(field, (candidate) => score(rule, candidate, settings.preferredFolders));
  }
  return field.map((candidate) => candidate.path).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))[0];
}

export interface SizedFile {
  path: string;
  size: number;
  sidecarBytes: number;
}

/** Bytes freed if every file but the keeper went to the trash with its sidecars. */
export function reclaimableBytes(files: SizedFile[], keeper: string): number {
  return files.filter((file) => file.path !== keeper).reduce((sum, file) => sum + file.size + file.sidecarBytes, 0);
}

/** The files to flag as rejected: every non-kept file of each selected group. */
export function extrasToReject(
  groups: Array<{ files: Array<{ path: string }> }>,
  keepers: Array<string>,
  selected: Array<boolean>,
): string[] {
  return groups.flatMap((group, index) =>
    selected[index] ? group.files.map((file) => file.path).filter((path) => path !== keepers[index]) : [],
  );
}
