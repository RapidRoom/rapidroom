import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import { Invokes } from '../../types/invokes';
import { useLibraryStore } from '../../store/useLibraryStore';
import { refreshLibrarySearch } from '../../hooks/useSortedLibrary';
import { bumpMetaRevision, shortcutTargets, useOrganizeStore } from '../../store/useOrganizeStore';
import { resolveTargetPaths } from '../../hooks/useLibraryActions';
import { isImmichPath } from '../immichApi';
import { goneFrom, photosLeft } from '../filterExitUndo';
import { sendValues } from '../libraryMetadataWrites';
import { reportLibraryError, undoable } from '../libraryOps';
import { NOTHING_STEPPED } from '../libraryUndo';
import { guardOfflineCommand } from '../offlinePolicy';
import { askedAt, inValueOrder, unreadPaths, valuesRead, type ValueEdit } from './pendingValues';
import { formatCoordinates, type Coordinates } from './parseLocation';
import { openSetLocationFrom } from './setLocationFrom';
import { reportUnsaved, type UnsavedPhoto } from './unsavedPhotos';

/** What the panel shows: the location set in RapidRoom, or else the one in the file. */
export interface ShownLocation {
  gps: Coordinates | null;
  fromFile: boolean;
  removed: boolean;
}

type OwnLocations = Record<string, { gps: Coordinates | null; removed: boolean }>;

const CHUNK = 200;

const loadLocations = (paths: string[]) =>
  invoke<Record<string, ShownLocation>>(Invokes.LoadLocationsForPaths, { paths });

export const useCopiedLocation = create<{ gps: Coordinates | null }>(() => ({ gps: null }));

/** Sets the location, or removes it with `null`. True if a photo changed. */
export const setLocation = async (gps: Coordinates | null, paths?: string[], message?: string): Promise<boolean> => {
  if (!guardOfflineCommand(Invokes.SetLocationForPaths)) return false;
  return inValueOrder(askedAt(), (edit) => setLocationInTurn(gps, paths, message, edit));
};

const setLocationInTurn = async (
  gps: Coordinates | null,
  paths: string[] | undefined,
  message: string | undefined,
  edit: ValueEdit,
): Promise<boolean> => {
  // Which photos share a stack is one of the values that may still be read.
  const { selectedPaths, expandedPaths, applyToStack } = resolveTargetPaths(paths);
  // Not all of an Immich album: each photo is a question to the server.
  const listed = applyToStack ? useLibraryStore.getState().imageList.map((image) => image.path) : [];
  const needed = [...expandedPaths, ...listed.filter((path) => !isImmichPath(path))];
  if (selectedPaths.length === 0) return false;
  const names = await valuesRead([...selectedPaths, ...needed], true, edit);
  if (!names) return false;
  const unread = unreadPaths();
  const targets = resolveTargetPaths(names.slice(0, selectedPaths.length)).expandedPaths.filter(
    (path) => !unread.has(path),
  );
  if (targets.length === 0) return false;
  // Not the rest of the folder, which only tells the stacks: renames there need not wait.
  edit.names = targets;

  let before: OwnLocations = {};
  return undoable(
    i18n.t('library.navigator.actions.edit', { name: i18n.t('editor.metadata.gps.title') }),
    async () => {
      const paths = await photosLeft(targets);
      if (paths.length === 0) return NOTHING_STEPPED;
      before = await sendValues(() => invoke<OwnLocations>(Invokes.SetLocationForPaths, { paths, gps }), paths);
      bumpMetaRevision();
      // A location filter may be on.
      refreshLibrarySearch();
      return Object.keys(before).length > 0;
    },
    async () => {
      const left = await photosLeft(Object.keys(before));
      if (left.length === 0) return NOTHING_STEPPED;
      const locations = Object.fromEntries(left.map((path) => [path, before[path]]));
      await sendValues(() => invoke(Invokes.RestoreLocations, { locations }), left);
      bumpMetaRevision();
      refreshLibrarySearch();
    },
    { at: edit.at, message, passesOn: true, countGone: goneFrom(() => Object.keys(before)) },
  );
};

/**
 * Each photo its own place, as one undo step. Photos that can't be saved are named, and keep no other
 * from its place. `paths` are exactly the photos meant: stacks and RAW+JPEG groups were added before.
 */
export const placePhotos = async (places: Map<string, Coordinates>): Promise<boolean> => {
  if (places.size === 0 || !guardOfflineCommand(Invokes.PlacePhotos)) return false;
  return inValueOrder(askedAt(), (edit) => placePhotosInTurn(places, edit));
};

const placePhotosInTurn = async (places: Map<string, Coordinates>, edit: ValueEdit): Promise<boolean> => {
  const asked = [...places.keys()];
  const names = await valuesRead(asked, true, edit);
  if (!names) return false;
  const unread = unreadPaths();
  const placed = new Map(
    names.map((path, index) => [path, places.get(asked[index])!] as const).filter(([path]) => !unread.has(path)),
  );

  let before: OwnLocations = {};
  let isFirst = true;
  const shown = () => {
    bumpMetaRevision();
    // A location filter may be on.
    refreshLibrarySearch();
  };
  return undoable(
    i18n.t('library.navigator.actions.edit', { name: i18n.t('editor.metadata.gps.title') }),
    async () => {
      const paths = await photosLeft(isFirst ? [...placed.keys()] : Object.keys(before));
      if (paths.length === 0) return NOTHING_STEPPED;
      try {
        const saved = await sendValues(
          () =>
            invoke<{ before: OwnLocations; unsaved: UnsavedPhoto[] }>(Invokes.PlacePhotos, {
              places: Object.fromEntries(paths.map((path) => [path, placed.get(path)])),
            }),
          paths,
        );
        before = saved.before;
        isFirst = false;
        reportUnsaved(saved.unsaved, paths);
      } finally {
        shown();
      }
      return Object.keys(before).length > 0;
    },
    async () => {
      const left = await photosLeft(Object.keys(before));
      if (left.length === 0) return NOTHING_STEPPED;
      const locations = Object.fromEntries(left.map((path) => [path, before[path]]));
      await sendValues(() => invoke(Invokes.RestoreLocations, { locations }), left);
      shown();
    },
    {
      at: edit.at,
      message: () => i18n.t('photoLocation.from.done', { number: Object.keys(before).length }),
      passesOn: true,
      countGone: goneFrom(() => Object.keys(before)),
    },
  );
};

export const removeLocation = (paths?: string[]) => setLocation(null, paths, i18n.t('photoLocation.removed'));

export const copyLocation = async (path: string | undefined) => {
  if (!path) return;
  try {
    const { gps } = (await loadLocations([path]))[path];
    if (!gps) {
      toast.info(i18n.t('photoLocation.none'));
      return;
    }
    useCopiedLocation.setState({ gps });
    await navigator.clipboard?.writeText(formatCoordinates(gps)).catch(console.error);
  } catch (err) {
    reportLibraryError(err);
  }
};

export const pasteLocation = async (paths?: string[]) => {
  const { gps } = useCopiedLocation.getState();
  if (gps) await setLocation(gps, paths, i18n.t('photoLocation.pasted'));
};

const copySource = () => {
  const { libraryActivePath } = useLibraryStore.getState();
  const targets = shortcutTargets();
  return libraryActivePath && targets.includes(libraryActivePath) ? libraryActivePath : targets[0];
};

/** In the command palette only, without a default shortcut. */
export const locationActions = {
  copy_location: {
    shouldFire: () => shortcutTargets().length > 0,
    execute: () => void copyLocation(copySource()),
  },
  paste_location: {
    shouldFire: () => shortcutTargets().length > 0 && useCopiedLocation.getState().gps !== null,
    execute: () => void pasteLocation(shortcutTargets()),
  },
  set_location_from: {
    shouldFire: () => shortcutTargets().length > 0,
    execute: () => openSetLocationFrom(shortcutTargets()),
  },
  remove_location: {
    shouldFire: () => shortcutTargets().length > 0,
    execute: () => void removeLocation(shortcutTargets()),
  },
};

export interface LoadedLocations {
  /** Of the photo in the panel. */
  active: ShownLocation | null;
  /** What all photos of the selection have. */
  shared: ShownLocation | null;
  isMixed: boolean;
}

const NOTHING: LoadedLocations = { active: null, shared: null, isMixed: false };

const sameGps = (a: Coordinates | null, b: Coordinates | null) =>
  a?.lat === b?.lat && a?.lon === b?.lon && (a?.alt ?? null) === (b?.alt ?? null);

/** Reads a large selection in parts, and only until two photos differ. */
export const usePhotoLocations = (targetPaths: string[], activePath: string | undefined): LoadedLocations => {
  const revision = useOrganizeStore((state) => state.metaRevision);
  const [loaded, setLoaded] = useState<{ paths: string[]; locations: LoadedLocations } | null>(null);
  const paths = useMemo(
    () => [...new Set([...(activePath ? [activePath] : []), ...targetPaths])],
    [activePath, targetPaths.join('\n')],
  );

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      const targets = new Set(targetPaths);
      let active: ShownLocation | null = null;
      let shared: ShownLocation | null = null;
      for (let start = 0; start < paths.length; start += CHUNK) {
        const chunk = paths.slice(start, start + CHUNK);
        const locations = await loadLocations(chunk);
        if (cancelled) return;
        if (start === 0 && activePath) active = locations[activePath] ?? null;
        for (const path of chunk.filter((path) => targets.has(path) && locations[path])) {
          shared ??= locations[path];
          if (sameGps(shared.gps, locations[path].gps)) continue;
          setLoaded({ paths, locations: { active, shared: null, isMixed: true } });
          return;
        }
      }
      setLoaded({ paths, locations: { active, shared, isMixed: false } });
    };
    // Selecting with the arrow keys must not read every photo on the way.
    const timer = setTimeout(() => load().catch(console.error), paths.length > 1 ? 150 : 0);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [paths, revision]);

  // Another photo's answer must not even be shown once: the map would ask for the place of this one.
  return loaded?.paths === paths ? loaded.locations : NOTHING;
};
