import { invoke } from '@tauri-apps/api/core';
import { create } from 'zustand';
import type { Adjustments, CameraProfileChoice } from '../utils/adjustments';

/** An installed camera profile (.dcp). `camera` is the camera it was made for, as `cameraId` of a photo. */
export interface CameraProfileEntry {
  name: string;
  digest: string;
  camera: string;
}

export interface CameraProfileImport {
  imported: string[];
  blackAndWhite: string[];
  failed: string[];
}

interface CameraProfileState {
  entries: CameraProfileEntry[] | null;
  refresh(): Promise<CameraProfileEntry[]>;
}

export const useCameraProfiles = create<CameraProfileState>((set) => ({
  entries: null,
  refresh: async () => {
    const entries = await invoke<CameraProfileEntry[]>('list_camera_profiles');
    set({ entries });
    return entries;
  },
}));

/** The profile a photo is rendered with: that file, else the one of the same name for its camera (`find` in library.rs). */
export const findCameraProfile = (
  entries: CameraProfileEntry[] | null,
  choice: CameraProfileChoice | null | undefined,
  cameraId: string | null | undefined,
): CameraProfileEntry | undefined => {
  if (!choice || !cameraId) return undefined;
  const own = entries?.filter((entry) => entry.camera === cameraId) ?? [];
  return own.find((entry) => entry.digest === choice.digest) ?? own.find((entry) => entry.name === choice.name);
};

/** What the Profile row of the open photo shows, and whether a profile renders it. */
export const usePhotoCameraProfile = (
  adjustments: Adjustments,
  { isRaw, hasCameraMatch, cameraId }: { isRaw?: boolean; hasCameraMatch?: boolean; cameraId?: string | null },
) => {
  // Every raw, so that a merged one, which can use no profile, can say so.
  const showProfile = !!(isRaw || hasCameraMatch || cameraId);
  // A converted negative is not rendered as a raw (effective_is_raw in negative_conversion.rs).
  const profileCamera = adjustments.negativeConversionEnabled ? null : cameraId;
  const hasProfile = useCameraProfiles(
    (state) => showProfile && !!findCameraProfile(state.entries, adjustments.cameraProfile, profileCamera),
  );
  return { showProfile, profileCamera, hasProfile };
};
