import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';
import { resolveTargetPaths } from '../../hooks/useLibraryActions';
import { Invokes } from '../../types/invokes';
import { useLibraryStore } from '../../store/useLibraryStore';
import { guardOfflineCommand } from '../offlinePolicy';
import type { KnownPoint, PhotoMoment } from './placeMatching';

/** The photos that "Set Location From…" is open for (#1225). */
export const useSetLocationFrom = create<{ paths: string[] | null }>(() => ({ paths: null }));

export const openSetLocationFrom = (paths?: string[]) => {
  if (!guardOfflineCommand(Invokes.PlacePhotos)) return;
  const { expandedPaths } = resolveTargetPaths(paths);
  if (expandedPaths.length > 0) useSetLocationFrom.setState({ paths: expandedPaths });
};

export const closeSetLocationFrom = () => useSetLocationFrom.setState({ paths: null });

/** The photos in the grid that are files of their own. Clips are left out: many have no exact time. */
export const openFolderPhotos = () =>
  useLibraryStore
    .getState()
    .imageList.filter(
      ({ is_cloud_placeholder, is_video, is_video_project, is_virtual_copy }) =>
        !(is_cloud_placeholder || is_video || is_video_project || is_virtual_copy),
    )
    .map((image) => image.path);

const CHUNK = 100;

/** In parts, so that a slow folder shows how far it is. Null once `isStopped` says so. */
export const readMoments = async (
  paths: string[],
  isSource: boolean,
  isStopped: () => boolean,
  onProgress: (done: number, total: number) => void = () => {},
): Promise<PhotoMoment[] | null> => {
  const moments: PhotoMoment[] = [];
  for (let start = 0; start < paths.length; start += CHUNK) {
    onProgress(start, paths.length);
    const part = await invoke<PhotoMoment[]>(Invokes.ReadPhotoMoments, {
      paths: paths.slice(start, start + CHUNK),
      isSource,
    });
    if (isStopped()) return null;
    moments.push(...part);
  }
  return moments;
};

/** Photos whose own file has a place, which is the one used. One that RapidRoom gave is no proof for the next photo. */
export const pointsOfPhotos = (moments: PhotoMoment[]) =>
  moments.filter((moment) => moment.inFile && moment.gps && (moment.utc !== null || moment.clock !== null));

export const asPoint = ({ utc, clock, gps }: PhotoMoment): KnownPoint => ({ utc, clock, ...gps! });

type TrackPoint = [time: number, lat: number, lon: number, alt: number | null, segment: number];

export const readGpx = async (paths: string[]) => {
  const { points, leftOut } = await invoke<{ points: TrackPoint[]; leftOut: number }>(Invokes.ReadGpxPoints, { paths });
  return {
    leftOut,
    points: points.map(([utc, lat, lon, alt, segment]): KnownPoint => ({ utc, clock: null, lat, lon, alt, segment })),
  };
};
