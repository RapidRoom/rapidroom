// @vitest-environment jsdom
// #1355: keyword sets and smart albums follow a renamed, moved or merged keyword, and go back with an undo.
import { beforeEach, expect, it } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useOrganizeStore } from '../../store/useOrganizeStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import type { AlbumItem } from '../../types/library';
import type { KeywordNode } from '../../types/organize';
import type { AppSettings } from '../../types/settings';
import { deleteKeyword, mergeKeyword, renameKeyword } from '../libraryOps';
import { forgetLibraryChanges, undoLibraryChange } from '../libraryUndo';

const node = (path: string[], children: KeywordNode[] = []) =>
  ({
    id: path.join('|'),
    name: path.at(-1),
    path,
    synonyms: [],
    flags: {},
    count: 1,
    children,
  }) as unknown as KeywordNode;
const japan = node(['Places', 'Japan']);
const nippon = node(['Nippon'], [node(['Nippon', 'Kyoto'])]);

const RULES = [
  'rating:>=3 (kw:Nippon OR -kw:"nippon|kyoto") kw:Nippon2',
  'kw:"Nippon x" taken:>=2025-01-01',
  'keyword:"Nippon"',
];
const SET = [['Nippon'], ['Dog'], ['Nippon', 'Kyoto'], ['Places', 'Japan']];
let tree: AlbumItem[];

const rules = () =>
  tree.flatMap((item) => (item.type === 'album' ? [item.rule] : item.type === 'smart' ? item.rules.search.tags : []));
const keywordSet = () => useSettingsStore.getState().appSettings!.keywordSets![0]!.keywords;

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  tree = [
    ...RULES.map((rule, index) => ({ type: 'album', kind: 'smart', id: `${index}`, name: 'a', images: [], rule })),
    { type: 'smart', id: 's', name: 's', rules: { version: 1, search: { tags: ['rating:5', 'kw:Nippon'] } } },
  ] as unknown as AlbumItem[];
  useLibraryStore.setState({ albumTree: tree });
  useOrganizeStore.setState({
    keywordTree: [node(['Places'], [japan]), nippon],
    painter: ['Nippon'],
    recentKeywords: [['Nippon'], ['Dog']],
  });
  useSettingsStore.setState({
    appSettings: { keywordSets: [{ name: '', keywords: SET }] } as unknown as AppSettings,
    handleSettingsChange: async (appSettings) => useSettingsStore.setState({ appSettings }),
  });
  let revision = 0;
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree, revision }));
  mockCommand(Invokes.GetAlbums, () => tree);
  mockCommand(Invokes.SaveAlbums, (args) => {
    tree = args!.tree as AlbumItem[];
    return { tree, revision: ++revision };
  });
  mockCommand(Invokes.KeywordTree, () => useOrganizeStore.getState().keywordTree);
  mockCommand(Invokes.KeywordMerge, () => ({}));
  mockCommand(Invokes.KeywordDelete, () => ({}));
  mockCommand(Invokes.KeywordRestore, () => undefined);
});

it('a merge reaches the sets, the painter and the smart albums, and its undo gives all back', async () => {
  const before = rules();
  await mergeKeyword(nippon, japan);
  expect(rules()).toEqual([
    'rating:>=3 (kw:Places|Japan OR -kw:Places|Japan|Kyoto) kw:Nippon2',
    'kw:"Nippon x" taken:>=2025-01-01',
    'kw:Places|Japan',
    'rating:5',
    'kw:Places|Japan',
  ]);
  // The key of a keyword that the set has already stays free, and the others keep theirs.
  expect(keywordSet()).toEqual([[], ['Dog'], ['Places', 'Japan', 'Kyoto'], ['Places', 'Japan']]);
  expect(useOrganizeStore.getState()).toMatchObject({
    painter: ['Places', 'Japan'],
    recentKeywords: [['Places', 'Japan'], ['Dog']],
  });
  await undoLibraryChange();
  expect(rules()).toEqual(before);
  expect(keywordSet()).toEqual(SET);
});

it('a rename is followed there and back', async () => {
  mockCommand(Invokes.KeywordRename, () => {
    const isBack = useOrganizeStore.getState().keywordTree[1]!.name === 'Japan 2';
    const renamed = isBack ? nippon : node(['Japan 2'], [node(['Japan 2', 'Kyoto'])]);
    mockCommand(Invokes.KeywordTree, () => [node(['Places'], [japan]), renamed]);
    return renamed.id;
  });
  await renameKeyword(nippon, 'Japan 2');
  expect(rules()[2]).toBe('kw:"Japan 2"');
  expect(keywordSet()[2]).toEqual(['Japan 2', 'Kyoto']);
  await undoLibraryChange();
  expect(rules()[2]).toBe('kw:Nippon');
  expect(keywordSet()).toEqual(SET);
});

it('a deleted keyword leaves the sets, and a smart album keeps its rule', async () => {
  const before = rules();
  await deleteKeyword(nippon);
  expect(rules()).toEqual(before);
  expect(keywordSet()).toEqual([[], ['Dog'], [], ['Places', 'Japan']]);
  await undoLibraryChange();
  expect(keywordSet()).toEqual(SET);
});
