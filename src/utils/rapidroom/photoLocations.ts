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
import { noteLibraryWriteFailure, sendValues } from '../libraryMetadataWrites';
import { baseName, reportLibraryError, undoable } from '../libraryOps';
import { NOTHING_STEPPED } from '../libraryUndo';
import { guardOfflineCommand } from '../offlinePolicy';
import { askedAt, inValueOrder, unreadPaths, valuesRead, type ValueEdit } from './pendingValues';
import { nameList } from './nameList';
import { formatCoordinates, type Coordinates } from './parseLocation';
import { openSetLocationFrom } from './setLocationFrom';
import { reportUnsaved, type UnsavedPhoto } from './unsavedPhotos';

/** What the panel shows: the location set in RapidRoom, or else the one in the file. */
export interface ShownLocation {
  gps: Coordinates | null;
  fromFile: boolean;
  removed: boolean;
}

interface OwnLocation {
  gps: Coordinates | null;
  removed: boolean;
}
type OwnLocations = Record<string, OwnLocation>;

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

  return changeLocations(
    targets,
    edit,
    (paths) => sendLocations<PlaceSteps>(Invokes.SetLocationForPaths, { paths, gps }, paths),
    message,
  );
};

/** For photos that got another location meanwhile, from a sync or another program: they keep it. */
const reportOtherPlace = (paths: string[]) => {
  if (paths.length === 0) return;
  const names = [...new Set(paths.map((path) => baseName(path.split('?vc=')[0])))];
  toast.info(i18n.t('photoLocation.from.changed', { number: paths.length, names: nameList(names) }));
};

/** A new place, and the location that the user saw when choosing it. */
interface NewPlace {
  gps: Coordinates;
  seen: OwnLocation;
}

interface Placed {
  before: OwnLocations;
  after: OwnLocations;
  changed: string[];
  unsaved: UnsavedPhoto[];
}

interface PlacesRestored {
  restored: string[];
  changed: string[];
  unsaved: UnsavedPhoto[];
}

/**
 * Each photo its own place, as one undo step. Photos that can't be saved are named, and keep no other
 * from its place. `paths` are exactly the photos meant: stacks and RAW+JPEG groups were added before.
 */
export const placePhotos = async (places: Map<string, NewPlace>): Promise<boolean> => {
  if (places.size === 0 || !guardOfflineCommand(Invokes.PlacePhotos)) return false;
  return inValueOrder(askedAt(), (edit) => placePhotosInTurn(places, edit));
};

const placePhotosInTurn = async (places: Map<string, NewPlace>, edit: ValueEdit): Promise<boolean> => {
  const asked = [...places.keys()];
  const names = await valuesRead(asked, true, edit);
  if (!names) return false;
  const unread = unreadPaths();
  const wanted = new Map(
    names.map((path, index) => [path, places.get(asked[index])!] as const).filter(([path]) => !unread.has(path)),
  );

  return changeLocations(
    [...wanted.keys()],
    edit,
    async (paths) => {
      const args = { places: Object.fromEntries(paths.map((path) => [path, wanted.get(path)])) };
      const placed = await sendLocations<Placed>(Invokes.PlacePhotos, args, paths);
      reportOtherPlace(placed.changed);
      reportUnsaved(placed.unsaved, paths);
      return Object.fromEntries(
        Object.entries(placed.before).map(([path, to]) => [path, { from: placed.after[path], to }]),
      );
    },
    (number) => i18n.t('photoLocation.from.done', { number }),
  );
};

type PlaceSteps = Record<string, { from: OwnLocation; to: OwnLocation }>;

const sendLocations = async <T>(command: Invokes, args: Record<string, unknown>, paths: string[]) => {
  try {
    return await sendValues(() => invoke<T>(command, args), paths);
  } finally {
    bumpMetaRevision();
    // A location filter may be on.
    refreshLibrarySearch();
  }
};

/** Every location command reverses only the values the step left on disk. */
const changeLocations = (
  targets: string[],
  edit: ValueEdit,
  apply: (paths: string[]) => Promise<PlaceSteps>,
  message?: string | ((number: number) => string),
) => {
  let undo: PlaceSteps | null = null;
  const placedPaths = () => Object.keys(undo ?? {});
  /** Whether a photo has the place of this step or the one before it. Without those that got another one since. */
  const isPlaced = new Map<string, boolean>();
  let isAllGone = false;
  const restore = async (isUndo: boolean) => {
    const left = await photosLeft([...isPlaced.keys()].filter((path) => isPlaced.get(path) === isUndo));
    isAllGone = left.length === 0;
    if (isAllGone) return NOTHING_STEPPED;
    const steps = Object.fromEntries(
      left.map((path) => {
        const { from, to } = undo![path];
        return [path, isUndo ? { from, to } : { from: to, to: from }];
      }),
    );
    const { changed, restored, unsaved } = await sendLocations<PlacesRestored>(Invokes.RestorePlaces, { steps }, left);
    reportOtherPlace(changed);
    if (unsaved.length > 0) noteLibraryWriteFailure();
    reportUnsaved(unsaved, left);
    changed.forEach((path) => isPlaced.delete(path));
    restored.forEach((path) => isPlaced.set(path, !isUndo));
    if (restored.length > 0) return true;
    return unsaved.length > 0 ? false : NOTHING_STEPPED;
  };
  return undoable(
    i18n.t('library.navigator.actions.edit', { name: i18n.t('editor.metadata.gps.title') }),
    async () => {
      if (undo) return restore(false);
      const paths = await photosLeft(targets);
      if (paths.length === 0) return NOTHING_STEPPED;
      undo = await apply(paths);
      placedPaths().forEach((path) => isPlaced.set(path, true));
      return placedPaths().length > 0;
    },
    () => restore(true),
    {
      at: edit.at,
      message: typeof message === 'function' ? () => message(placedPaths().length) : message,
      passesOn: () => isAllGone,
      countGone: goneFrom(placedPaths),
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
