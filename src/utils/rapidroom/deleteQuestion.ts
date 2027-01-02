import type { TFunction } from 'i18next';
import { useLibraryStore } from '../../store/useLibraryStore';
import { immichMediaRefs, standForTwoInImmich } from '../immichApi';

/** Where photos of Immich and the files made from them go (#1349). Empty without such photos. */
export const immichTrashNotes = async (
  paths: string[],
  wholeStack: boolean,
  isImmich: (path: string) => boolean,
  t: TFunction,
) => {
  const originals = new Set(paths.filter((path) => !path.includes('?vc=') && isImmich(path)));
  if (originals.size === 0) return [];
  const hasCopies = useLibraryStore
    .getState()
    .imageList.some(({ path }) => path.includes('?vc=') && originals.has(path.split('?vc=')[0]));
  const areTwo = await standForTwoInImmich([...originals], wholeStack);
  return [
    t('library.delete.toImmichTrash'),
    ...(areTwo ? [t('library.delete.immichPairs')] : []),
    ...(hasCopies ? [t('library.delete.immichCopies')] : []),
  ];
};

/** Which of `paths` are photos of Immich, and not copies that were made from them on this computer. */
export const findImmichPhotos = async (paths: string[]) => {
  const refs = await immichMediaRefs(paths).catch(() => null);
  const found = new Set(paths.filter((_, index) => refs?.[index]));
  return (path: string) => found.has(path);
};

/** The words of the question before `paths` are deleted. */
export const deleteQuestion = async (paths: string[], withCopies: boolean, t: TFunction) => {
  const isImmich = await findImmichPhotos(paths);
  const question = withCopies
    ? t('library.delete.withCopies')
    : paths.length > 1
      ? t('library.delete.several', { items: paths.length })
      : t(paths[0].includes('?vc=') ? 'library.delete.oneCopy' : 'library.delete.onePhoto');
  // A virtual copy is a file on this computer, also that of an Immich photo.
  const isLocal = paths.some((path) => path.includes('?vc=') || !isImmich(path));
  return [
    question,
    [
      ...(isLocal ? [t('library.delete.toTrash')] : []),
      ...(await immichTrashNotes(paths, withCopies, isImmich, t)),
    ].join(' '),
    ...(withCopies ? [] : [t('library.delete.moreOptions')]),
  ].join('\n\n');
};
