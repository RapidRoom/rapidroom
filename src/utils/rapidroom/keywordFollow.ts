import { useLibraryStore } from '../../store/useLibraryStore';
import { keywordChip, loadAlbums } from '../../store/useNavigatorStore';
import { useOrganizeStore } from '../../store/useOrganizeStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AlbumItem } from '../../types/library';
import type { KeywordNode, KeywordSet } from '../../types/organize';
import { editAlbumTree } from '../albums';
import { flattenKeywordTree, hasKeyword, keywordKey, keywordValue, type KeywordPath } from '../keywords';
import { patchSettings } from './patchSettings';

export interface KeywordMove {
  from: KeywordPath;
  /** Null for a deleted keyword. */
  to: KeywordPath | null;
}

/** The keyword and the ones below it, with their new paths. */
export const keywordMoves = (keyword: KeywordNode, to: KeywordPath | null): KeywordMove[] =>
  flattenKeywordTree([keyword]).map(({ path }) => ({
    from: path,
    to: to && [...to, ...path.slice(keyword.path.length)],
  }));

const keyOf = (path: KeywordPath) => keywordKey(path).toLocaleLowerCase();

/** The sets with the new paths. A keyword that is gone, or in the set already, leaves its key free: the others keep theirs. */
const movedSets = (sets: KeywordSet[], targets: Map<string, KeywordPath | null>) =>
  sets.map((set) => {
    if (!set.keywords.some((path) => targets.has(keyOf(path)))) return set;
    const stays = set.keywords.filter((path) => !targets.has(keyOf(path)));
    const keywords = set.keywords.map((path) => {
      const to = targets.get(keyOf(path));
      return to === undefined ? path : to && !hasKeyword(stays, to) ? to : [];
    });
    return { ...set, keywords };
  });

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const bare = (value: string) => value.replace(/"/g, '').toLowerCase();

/** Only whole terms of a rule change, so the rest keeps its meaning. A deleted keyword stays: without it, all photos match. */
const ruleMover = (moves: KeywordMove[]) => {
  const chips = new Map(
    moves.flatMap(({ from, to }) => (to ? [[bare(keywordValue(from)), keywordChip(to)] as const] : [])),
  );
  if (chips.size === 0) return null;
  // Without quotes only as the app writes it: kw:New York are two terms.
  const values = moves.flatMap(({ from }) => [`"${keywordValue(from)}"`, keywordChip(from).slice('kw:'.length)]);
  const terms = new RegExp(`(?<=^|[\\s(-])(?:kw|keyword|tag):(${values.map(escaped).join('|')})(?=$|[\\s)])`, 'gi');
  return (rule: string) => rule.replace(terms, (term, value: string) => chips.get(bare(value)) ?? term);
};

const sameAs = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Changes each part of a smart album's rules that holds search terms. */
const editRules = (items: AlbumItem[], edit: (id: string, terms: string) => string): boolean =>
  items.reduce((changed, item) => {
    if (item.type === 'group') return editRules(item.children, edit) || changed;
    if (item.type === 'album') {
      const rule = item.rule && edit(item.id, item.rule);
      if (!rule || rule === item.rule) return changed;
      item.rule = rule;
      return true;
    }
    const tags = item.rules.version === 1 && item.rules.search.tags;
    if (!tags) return changed;
    const next = tags.map((tag, index) => edit(`${item.id}/${index}`, tag));
    if (sameAs(next, tags)) return changed;
    item.rules.search.tags = next;
    return true;
  }, false);

/** Keyword sets, painter, recent keywords and smart albums follow. The result puts back what was not changed since. */
export const followInSetsAndAlbums = async (moves: KeywordMove[]) => {
  const targets = new Map(moves.map(({ from, to }) => [keyOf(from), to]));
  const follow = (path: KeywordPath) => targets.get(keyOf(path)) ?? (targets.has(keyOf(path)) ? null : path);
  const { painter, recentKeywords, setOrganize } = useOrganizeStore.getState();
  const recent = new Map<string, KeywordPath>();
  recentKeywords.map(follow).forEach((path) => path && recent.set(keyOf(path), path));
  setOrganize({ painter: painter && follow(painter), recentKeywords: [...recent.values()] });

  const sets = useSettingsStore.getState().appSettings?.keywordSets ?? [];
  const nextSets = movedSets(sets, targets);
  const haveSetsMoved = !sameAs(sets, nextSets);
  if (haveSetsMoved) patchSettings({ keywordSets: nextSets });

  const before = new Map<string, { old: string; next: string }>();
  const move = ruleMover(moves);
  const moveRules = (tree: AlbumItem[]) => {
    before.clear();
    return editRules(tree, (id, old) => {
      const next = move?.(old) ?? old;
      if (next !== old) before.set(id, { old, next });
      return next;
    });
  };
  if (moveRules(structuredClone(useLibraryStore.getState().albumTree))) {
    await editAlbumTree(moveRules);
    await loadAlbums();
  }

  return async () => {
    if (haveSetsMoved)
      patchSettings((settings) => ({
        ...settings,
        keywordSets: settings.keywordSets?.map((set, index) => (sameAs(set, nextSets[index]) ? sets[index]! : set)),
      }));
    if (before.size === 0) return;
    await editAlbumTree((tree) =>
      editRules(tree, (id, terms) => {
        const change = before.get(id);
        return change?.next === terms ? change.old : terms;
      }),
    );
    await loadAlbums();
  };
};
