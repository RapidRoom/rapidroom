import { createElement } from 'react';
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import type { ParseKeys } from 'i18next';
import { toast } from 'react-toastify';
import ActionToast from '../components/ui/ActionToast';
import { Invokes } from '../types/invokes';
import { CullingSuggestions, ImageAnalysisResult, ImageFile, ImageFlag } from '../types/library';
import { DuplicateGroup, PhotoGroup, PhotoGroupReason, ReviewKind } from '../types/organize';
import { LibraryScope } from '../types/organize';
import { findImage } from '../utils/imageFlags';
import { shownPhotos } from '../utils/groupingMode';
import { reportLibraryError, setPhotoFlags } from '../utils/libraryOps';
import { pathsViewId, useNavigatorStore } from './useNavigatorStore';
import { useLibraryStore } from './useLibraryStore';
import { useUIStore } from './useUIStore';

export const REVIEW_KINDS: Array<ReviewKind> = ['duplicates', 'culling'];

export const reviewViewId = (kind: ReviewKind) => pathsViewId(kind);

export const REVIEW_TITLES: Record<ReviewKind, ParseKeys> = {
  duplicates: 'library.duplicates.title',
  culling: 'library.review.culling',
};

interface ReviewState {
  groups: Record<ReviewKind, Array<PhotoGroup> | null>;
  suggestedRejects: Array<string>;
  isSearching: boolean;
}

export const useReviewStore = create<ReviewState>(() => ({
  groups: { duplicates: null, culling: null },
  suggestedRejects: [],
  isSearching: false,
}));

export const reviewKindOf = (albumId: string | null) =>
  REVIEW_KINDS.find((kind) => reviewViewId(kind) === albumId) ?? null;

export const groupPaths = (groups: Array<PhotoGroup> | null) => [
  ...new Set((groups ?? []).flatMap((group) => group.paths)),
];

/** The photos of the results shown as this album; null for any other. */
export const reviewPaths = (albumId: string) => {
  const kind = reviewKindOf(albumId);
  const groups = kind && useReviewStore.getState().groups[kind];
  return groups && groupPaths(groups);
};

const originalOf = (path: string) => path.split('?vc=')[0];

/** As the calculation has it: virtual copies, RAW and JPEG have the folder and the name without the extension in common. */
const shotKey = (path: string) => originalOf(path).replace(/\.[^./\\]*$/, '');

const shotOf = (group: PhotoGroup, path: string) => group.shots?.[path] ?? path;

/** Whether these are two files of one shot, and not two photos to choose from. */
export const isSameShot = (group: PhotoGroup, a: string, b: string) => shotOf(group, a) === shotOf(group, b);

/** The best photo of the group as it is shown: that can be the other half of its pair. */
export const shownBest = (group: PhotoGroup, images: Array<ImageFile>) =>
  images.some(({ path }) => path === group.best)
    ? group.best
    : images.find(({ path }) => group.best && isSameShot(group, path, group.best))?.path;

const INDEPENDENT_REASONS = new Set<PhotoGroupReason>(['blurry', 'closedEyes']);

export const shownGroups = (groups: Array<PhotoGroup> | null, imageList: Array<ImageFile>) => {
  const shown = new Set<string>();
  return (groups ?? []).flatMap((group) => {
    const isIndependent = INDEPENDENT_REASONS.has(group.reason);
    const images = group.paths
      .filter((path) => !shown.has(path))
      .map((path) => findImage(imageList, path))
      .filter((image): image is ImageFile => !!image);
    if (new Set(images.map(({ path }) => shotOf(group, path))).size < (isIndependent ? 1 : 2)) return [];
    images.forEach(({ path }) => shown.add(path));
    return [{ group, images, isIndependent }];
  });
};

const mergeOverlapping = (groups: Array<DuplicateGroup>) => {
  const groupByPath = new Map<string, DuplicateGroup>();
  groups.forEach((group) => {
    const overlapping = new Set(group.paths.flatMap((path) => groupByPath.get(path) ?? []));
    const paths = [...new Set([...[...overlapping].flatMap((other) => other.paths), ...group.paths])];
    const merged = { ...group, paths };
    paths.forEach((path) => groupByPath.set(path, merged));
  });
  return [...new Set(groupByPath.values())];
};

const setGroups = (kind: ReviewKind, groups: Array<PhotoGroup> | null, suggestedRejects?: Array<string>) =>
  useReviewStore.setState((state) => ({
    groups: { ...state.groups, [kind]: groups && groups.length > 0 ? groups : null },
    ...(suggestedRejects ? { suggestedRejects } : {}),
  }));

// Photos that a move put onto their identical twin, with the paths that undo brings back.
const joined = new Map<string, Array<string>>();

/** Renamed and moved photos stay in the results under their new paths. */
export const followReviewPaths = (follow: (path: string) => string) => {
  const { groups, suggestedRejects } = useReviewStore.getState();
  const wasJoined = new Map(joined);
  // A rename of the joined photo is no undo: its old name can belong to another photo then.
  const isSplit = (path: string) => !!wasJoined.get(path)?.includes(follow(path));
  const followAll = (path: string) => (isSplit(path) ? [path, follow(path)] : [follow(path)]);
  const sources = new Map<string, Array<string>>();
  groupPaths([...(groups.duplicates ?? []), ...(groups.culling ?? [])]).forEach((path) => {
    const others = wasJoined.get(path);
    if (follow(path) !== path) joined.delete(path);
    if (others && !isSplit(path)) joined.set(follow(path), others);
    sources.set(follow(path), [...(sources.get(follow(path)) ?? []), path]);
  });
  sources.forEach((from, to) => {
    if (from.length > 1)
      joined.set(
        to,
        from.filter((path) => path !== to),
      );
  });
  const moved = (group: PhotoGroup): PhotoGroup => ({
    ...group,
    paths: [...new Set(group.paths.flatMap(followAll))],
    best: group.best && follow(group.best),
    scores:
      group.scores &&
      Object.fromEntries(
        Object.entries(group.scores).flatMap(([path, score]) => followAll(path).map((to) => [to, score])),
      ),
    ...(group.shots && {
      shots: Object.fromEntries(
        Object.entries(group.shots).flatMap(([path, shot]) =>
          // Twins that are two photos again.
          isSplit(path) ? followAll(path).map((to) => [to, shotKey(to)]) : [[follow(path), shot]],
        ),
      ),
    }),
  });
  // A twin that was to be kept is not suggested because the other one was.
  const wasSuggested = new Set(suggestedRejects);
  const isSuggested = (path: string) => (sources.get(path) ?? []).every((from) => wasSuggested.has(from));
  useReviewStore.setState({
    groups: { duplicates: groups.duplicates?.map(moved) ?? null, culling: groups.culling?.map(moved) ?? null },
    suggestedRejects: [...new Set(suggestedRejects.map(follow))].filter(isSuggested),
  });
};

export const showReview = (kind: ReviewKind) => {
  const groups = useReviewStore.getState().groups[kind];
  if (!groups) return;
  useNavigatorStore.getState().actions?.openPaths(reviewViewId(kind), i18n.t(REVIEW_TITLES[kind]), groupPaths(groups));
};

export const clearReview = (kind: ReviewKind) => setGroups(kind, null, kind === 'culling' ? [] : undefined);

const currentView = () => {
  const { currentFolderPath, activeAlbumId } = useLibraryStore.getState();
  return [useUIStore.getState().activeView, currentFolderPath, activeAlbumId].join('\n');
};

export const findDuplicates = async (scope: LibraryScope | null, name: string) => {
  if (useReviewStore.getState().isSearching) return;
  useReviewStore.setState({ isSearching: true });
  const origin = currentView();
  try {
    const groups = mergeOverlapping(await invoke<Array<DuplicateGroup>>(Invokes.DuplicatesFind, { scope }));
    setGroups('duplicates', groups);
    if (groups.length === 0) {
      toast.info(i18n.t('library.duplicates.none', { name }));
    } else if (currentView() === origin) {
      showReview('duplicates');
    } else {
      const toastId = toast(
        createElement(ActionToast, {
          message: i18n.t('library.duplicates.found', { count: groups.length, name }),
          action: i18n.t('library.duplicates.show'),
          onAction: () => {
            toast.dismiss(toastId);
            showReview('duplicates');
          },
        }),
        { autoClose: 10000 },
      );
    }
  } catch (err) {
    reportLibraryError(err);
  } finally {
    useReviewStore.setState({ isSearching: false });
  }
};

/** `photos` are the files of each photo; the first one was calculated, and its result counts for all. */
export const showCullingResults = (
  result: CullingSuggestions,
  protectedPaths: Set<string>,
  photos: Array<Array<string>>,
) => {
  const photoOf = new Map(photos.flatMap((files) => files.map((path) => [path, files])));
  const filesOf = (path: string) => photoOf.get(path) ?? [path];
  const groupOf = (
    reason: PhotoGroupReason,
    images: Array<ImageAnalysisResult>,
    score?: (image: ImageAnalysisResult) => number,
  ): PhotoGroup => {
    const perFile = <T>(value: (image: ImageAnalysisResult) => T): Record<string, T> =>
      Object.fromEntries(images.flatMap((image) => filesOf(image.path).map((path) => [path, value(image)])));
    return {
      reason,
      paths: images.flatMap(({ path }) => filesOf(path)),
      scores: score && perFile(score),
      shots: perFile(({ path }) => shotKey(path)),
    };
  };
  const groups: Array<PhotoGroup> = [
    ...result.similarGroups.map((members) => ({
      ...groupOf('similar', members, (image) => Math.round(image.qualityScore * 100)),
      best: members[0]?.path,
    })),
    ...(result.blurryImages.length > 0
      ? [groupOf('blurry', result.blurryImages, (image) => Math.round(image.sharpness))]
      : []),
    ...(result.closedEyes.length > 0 ? [groupOf('closedEyes', result.closedEyes)] : []),
  ];
  // A photo that is deleted takes its virtual copies with it, so a copy to keep also protects the photo.
  const kept = new Set([...protectedPaths].flatMap((path) => [...filesOf(path), ...filesOf(originalOf(path))]));
  const suggested = new Set<string>();
  groups.forEach((group) =>
    group.paths.forEach((path) => {
      if (!kept.has(path) && !(group.best && isSameShot(group, path, group.best))) suggested.add(path);
    }),
  );
  setGroups('culling', groups, [...suggested]);
  showReview('culling');
};

/** Photos with this many stars are never suggested for removal. */
export const PROTECTED_RATING = 2;

/**
 * What is still to reject: not what was picked, rejected or given stars since the calculation.
 * `allImages` also has the halves of pairs that are not shown; a pick or stars there count as well.
 */
export const pendingRejects = (
  suggestedRejects: Array<string>,
  shown: Array<ImageFile>,
  ratings: Record<string, number>,
  allImages = shown,
) => {
  const open = suggestedRejects.filter((path) => {
    const image = findImage(shown, path);
    return !!image && image.flag !== ImageFlag.Reject;
  });
  const isWanted = (path: string) =>
    findImage(allImages, path)?.flag === ImageFlag.Pick || (ratings[path] ?? 0) >= PROTECTED_RATING;
  return shownPhotos(allImages, open)
    .filter((files) => !files.some(isWanted))
    .map(([path]) => path);
};

export const rejectSuggested = (shown: Array<ImageFile>) => {
  const targets = pendingRejects(
    useReviewStore.getState().suggestedRejects,
    shown,
    useLibraryStore.getState().imageRatings,
    useLibraryStore.getState().imageList,
  );
  if (targets.length === 0) return;
  return setPhotoFlags(
    targets.map((path) => ({ path, flag: ImageFlag.Reject })),
    (count) => i18n.t('library.review.rejectSuggested', { count }),
  );
};
