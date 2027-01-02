import { useEffect, useCallback, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import {
  usePresetCatalog,
  setCatalogPresets,
  saveCatalogPresets,
  loadPresetCatalog,
  flushCatalogWrites,
} from '../store/usePresetCatalog';
import {
  Adjustments,
  CAMERA_LOOK_KEYS,
  COPYABLE_ADJUSTMENT_KEYS,
  ADJUSTMENT_GROUPS,
  INITIAL_ADJUSTMENTS,
} from '../utils/adjustments';
import { Folder } from '../types/library';
import { Invokes } from '../types/invokes';
import { Preset } from '../types/editor';
import { createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { captureAdjustments } from '../utils/adjustmentCapture';
import { withEyes } from '../utils/rapidroom/sectionEyes';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import type { PresetImportSummary } from '../utils/rapidroom/presetLeftOut';
import { curvePresetOverwriteKeys, useRapidRoomCurvePresets } from './useRapidRoomCurvePresets';

const BASE_LOOK_KEYS = ['baselineExposure', 'cameraExposureCompensation', ...CAMERA_LOOK_KEYS] as Array<
  keyof Adjustments
>;

// A preset overwritten with the open photo's edit is no longer the one from Lightroom.
const OWN_EDIT = { unavailableReason: undefined, leftOut: undefined };

export enum PresetListType {
  Folder = 'folder',
  Preset = 'preset',
}

export interface UserPreset {
  folder?: Folder;
  id?: string | undefined;
  name?: string | undefined;
  preset?: Preset;
}

export interface PresetImportFailure {
  fileName: string;
  error: string;
}

export interface PresetImportWarning {
  fileName: string;
  message: string;
}

export interface PresetImportResult {
  presets: Array<UserPreset>;
  summary: PresetImportSummary;
  failures: Array<PresetImportFailure>;
  warnings: Array<PresetImportWarning>;
}

function arrayMove<T>(array: T[], from: number, to: number): T[] {
  const newArray = array.slice();
  const [item] = newArray.splice(from, 1);
  newArray.splice(to, 0, item);
  return newArray;
}

export function usePresets(currentAdjustments: Adjustments) {
  const { presets, isLoading } = usePresetCatalog();
  const presetsRef = useRef(presets);
  presetsRef.current = presets;
  const captureRequest = useRef(0);

  const captureCurrent = async (
    includeMasks: boolean,
    includeCropTransform: boolean,
    tool: boolean,
    includedKeys: string[] = COPYABLE_ADJUSTMENT_KEYS,
  ) => {
    const request = ++captureRequest.current;
    const image = useEditorStore.getState().selectedImage;
    const settings = useSettingsStore.getState().appSettings;
    const list = presets;
    if (useEditorStore.getState().adjustments !== currentAdjustments) return null;
    const snapshot = structuredClone(currentAdjustments);
    const isCurrent = () => {
      const current = useEditorStore.getState();
      return (
        request === captureRequest.current &&
        current.selectedImage === image &&
        current.adjustments === currentAdjustments &&
        JSON.stringify(current.adjustments) === JSON.stringify(snapshot) &&
        useSettingsStore.getState().appSettings === settings &&
        presetsRef.current === list
      );
    };
    let defaults: Adjustments | undefined;
    if (tool) {
      try {
        defaults = await createResetAdjustmentsWithLensDefaults(image);
      } catch (error) {
        if (isCurrent()) toast.error(String(error));
        return null;
      }
      if (!isCurrent()) return null;
    }
    const geometry = ADJUSTMENT_GROUPS.geometry.flatMap((group) => group.keys);
    const masks = ADJUSTMENT_GROUPS.masks.flatMap((group) => group.keys);
    const keys = includedKeys.filter(
      (key) => (includeMasks || !masks.includes(key)) && (includeCropTransform || !geometry.includes(key)),
    );
    return { adjustments: captureAdjustments(snapshot, keys, defaults), isCurrent };
  };

  const setPresets = setCatalogPresets;
  const setIsLoading = (value: boolean) => usePresetCatalog.setState({ isLoading: value });
  const loadPresets = useCallback(() => loadPresetCatalog(true), []);
  const savePresetsToBackend = saveCatalogPresets;
  const { addCurvePreset, hasCurveChanges, isEmptyCurveOverwrite } = useRapidRoomCurvePresets(
    captureCurrent,
    presetsRef,
    setPresets,
    savePresetsToBackend,
  );

  useEffect(() => {
    void loadPresetCatalog().catch((error) => {
      console.error('Failed to load presets:', error);
      toast.error(i18n.t('settings.presetsLoadFailed', { error: String(error) }));
    });
    return () => {
      captureRequest.current++;
    };
  }, []);

  const addPreset = async (
    name: string,
    folderId: string | null = null,
    includeMasks: boolean = false,
    includeCropTransform: boolean = false,
    presetType: 'tool' | 'style' = 'style',
  ) => {
    const capture = await captureCurrent(includeMasks, includeCropTransform, presetType === 'tool');
    if (!capture?.isCurrent()) return null;
    const presetAdjustments = capture.adjustments;

    if (presetAdjustments.exposure !== undefined) {
      presetAdjustments.baselineExposure = currentAdjustments.baselineExposure;
      presetAdjustments.cameraExposureCompensation = currentAdjustments.cameraExposureCompensation;
    }

    const newPresetData: Preset = {
      adjustments: presetAdjustments,
      id: crypto.randomUUID(),
      name,
      includeMasks,
      includeCropTransform,
      presetType,
    };

    const currentPresets = presetsRef.current;
    let updatedPresets: Array<UserPreset>;
    if (folderId) {
      updatedPresets = currentPresets.map((item: UserPreset) => {
        if (item.folder && item.folder.id === folderId) {
          return {
            folder: {
              ...item.folder,
              children: [...item.folder.children, newPresetData],
            },
          };
        }
        return item;
      });
    } else {
      updatedPresets = [...currentPresets, { preset: newPresetData }];
    }

    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
    return newPresetData;
  };

  const addFolder = (name: string) => {
    const newFolder = {
      folder: {
        id: crypto.randomUUID(),
        name,
        children: [],
      },
    };

    setPresets((currentPresets: UserPreset[]) => {
      const updatedPresets = [...currentPresets];
      const firstPresetIndex = updatedPresets.findIndex((p: UserPreset) => p.preset);

      if (firstPresetIndex === -1) {
        updatedPresets.push(newFolder);
      } else {
        updatedPresets.splice(firstPresetIndex, 0, newFolder);
      }

      savePresetsToBackend(updatedPresets);
      return updatedPresets;
    });
  };

  // A menu can act on a list that has changed since it was opened, so these read the current one.
  const currentList = () => usePresetCatalog.getState().presets;

  const deleteItem = (id: string) => {
    let updatedPresets = currentList().filter((item: UserPreset) => item.preset?.id !== id && item.folder?.id !== id);
    updatedPresets = updatedPresets.map((item: UserPreset) => {
      if (item.folder) {
        return {
          folder: {
            ...item.folder,
            children: item.folder.children.filter((child) => child.id !== id),
          },
        };
      }
      return item;
    });
    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
  };

  const renameItem = (id: string | null, newName: string) => {
    const updatedPresets = presets.map((item: UserPreset) => {
      if (item.preset?.id === id) {
        return { preset: { ...item.preset, name: newName } };
      }
      if (item.folder?.id === id) {
        return { folder: { ...item.folder, name: newName } };
      }
      if (item.folder) {
        return {
          folder: {
            ...item.folder,
            children: item.folder.children.map((child) => (child.id === id ? { ...child, name: newName } : child)),
          },
        };
      }
      return item;
    });
    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
  };

  const toggleFavorite = (id: string) => {
    const toggle = (p: Preset) => (p.id === id ? { ...p, favorite: !p.favorite } : p);
    const updatedPresets = currentList().map((item: UserPreset) => {
      if (item.preset) return { preset: toggle(item.preset) };
      if (item.folder) return { folder: { ...item.folder, children: item.folder.children.map(toggle) } };
      return item;
    });
    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
  };

  const configurePreset = (
    id: string | null,
    name: string,
    includeMasks: boolean,
    includeCropTransform: boolean,
    presetType: 'tool' | 'style',
  ) => {
    let existingPreset: Preset | null = null;

    for (const item of presets) {
      if (item.preset?.id === id) {
        existingPreset = item.preset;
        break;
      }
      if (item.folder) {
        const found = item.folder.children.find((p: Preset) => p.id === id);
        if (found) {
          existingPreset = found;
          break;
        }
      }
    }

    if (!existingPreset) return null;

    const newAdjustments: Partial<Adjustments> = { ...existingPreset.adjustments };
    const oldType = existingPreset.presetType || 'style';

    const GEOMETRY_KEYS = ADJUSTMENT_GROUPS.geometry.flatMap((group) => group.keys);
    const MASK_KEYS = ADJUSTMENT_GROUPS.masks.flatMap((group) => group.keys);

    // Legacy saved presets have no per-photo baseline. Keep their existing
    // INITIAL-based conversion; the open photo cannot supply that provenance.
    if (oldType !== presetType) {
      if (presetType === 'tool') {
        for (const key of Object.keys(newAdjustments)) {
          if (JSON.stringify(newAdjustments[key]) === JSON.stringify(INITIAL_ADJUSTMENTS[key as keyof Adjustments])) {
            delete newAdjustments[key];
          }
        }
      } else {
        for (const key of COPYABLE_ADJUSTMENT_KEYS) {
          if (!includeMasks && MASK_KEYS.includes(key)) continue;
          if (!includeCropTransform && GEOMETRY_KEYS.includes(key)) continue;
          if (newAdjustments[key] === undefined) {
            newAdjustments[key] = INITIAL_ADJUSTMENTS[key as keyof Adjustments];
          }
        }
      }
    }

    // Configuring metadata or type must retain explicit flags and legacy omissions.
    for (const key of BASE_LOOK_KEYS) {
      const value = existingPreset.adjustments[key];
      if (value === undefined) delete newAdjustments[key];
      else Object.assign(newAdjustments, { [key]: value });
    }

    if (!includeMasks) {
      for (const k of MASK_KEYS) delete newAdjustments[k];
    }
    if (!includeCropTransform) {
      for (const k of GEOMETRY_KEYS) delete newAdjustments[k];
    }
    if (!Object.prototype.hasOwnProperty.call(newAdjustments, 'lensCorrectionMode'))
      delete newAdjustments.cameraLensCorrectionVersion;
    // Saved presets have their own policy provenance, including legacy omission.
    for (const key of BASE_LOOK_KEYS) {
      if (Object.prototype.hasOwnProperty.call(existingPreset.adjustments, key)) {
        newAdjustments[key] = existingPreset.adjustments[key];
      } else {
        delete newAdjustments[key];
      }
    }

    // One without eyes stays so: it switches on what it sets.
    const adjustments = existingPreset.adjustments.activeTools
      ? withEyes(newAdjustments, existingPreset.adjustments)
      : newAdjustments;
    let updatedPreset: Preset | null = null;
    const updatedPresets = presets.map((item: UserPreset) => {
      if (item.preset?.id === id) {
        updatedPreset = {
          ...item.preset,
          name,
          adjustments,
          includeMasks,
          includeCropTransform,
          presetType,
          curvePreset: presetType === 'tool' ? existingPreset.curvePreset : undefined,
        };
        return { preset: updatedPreset };
      }
      if (item.folder) {
        let found = false;
        const newChildren = item.folder.children.map((child: Preset) => {
          if (child.id === id) {
            found = true;
            updatedPreset = {
              ...child,
              name,
              adjustments,
              includeMasks,
              includeCropTransform,
              presetType,
              curvePreset: presetType === 'tool' ? existingPreset.curvePreset : undefined,
            };
            return updatedPreset;
          }
          return child;
        });
        if (found) {
          return { folder: { ...item.folder, children: newChildren } };
        }
      }
      return item;
    });

    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
    return updatedPreset;
  };

  const overwritePreset = async (id: string | null) => {
    let existingPreset: Preset | null = null;

    for (const item of presets) {
      if (item.preset?.id === id) {
        existingPreset = item.preset;
        break;
      }
      if (item.folder) {
        const found = item.folder.children.find((p: Preset) => p.id === id);
        if (found) {
          existingPreset = found;
          break;
        }
      }
    }

    if (!existingPreset) return null;

    const GEOMETRY_KEYS = ADJUSTMENT_GROUPS.geometry.flatMap((group) => group.keys);

    const includeMasks =
      existingPreset.includeMasks ??
      (existingPreset.adjustments?.masks && existingPreset.adjustments.masks.length > 0) ??
      false;
    const includeCropTransform =
      existingPreset.includeCropTransform ??
      GEOMETRY_KEYS.some((key) => existingPreset.adjustments?.[key] !== undefined) ??
      false;
    const presetType = existingPreset.presetType || 'style';

    const capture = await captureCurrent(
      includeMasks,
      includeCropTransform,
      presetType === 'tool',
      curvePresetOverwriteKeys(existingPreset),
    );
    if (!capture?.isCurrent() || isEmptyCurveOverwrite(existingPreset, capture.adjustments)) return null;
    const presetAdjustments = capture.adjustments;

    if (presetAdjustments.exposure !== undefined) {
      presetAdjustments.baselineExposure = currentAdjustments.baselineExposure;
      presetAdjustments.cameraExposureCompensation = currentAdjustments.cameraExposureCompensation;
    }

    let updatedPreset: Preset | null = null;
    const updatedPresets = presets.map((item: UserPreset) => {
      if (item.preset?.id === id) {
        updatedPreset = {
          ...item.preset,
          ...OWN_EDIT,
          adjustments: presetAdjustments,
          includeMasks,
          includeCropTransform,
          presetType,
        };
        return { preset: updatedPreset };
      }
      if (item.folder) {
        let found = false;
        const newChildren = item.folder.children.map((child: Preset) => {
          if (child.id === id) {
            found = true;
            updatedPreset = {
              ...child,
              ...OWN_EDIT,
              adjustments: presetAdjustments,
              includeMasks,
              includeCropTransform,
              presetType,
            };
            return updatedPreset;
          }
          return child;
        });
        if (found) {
          return { folder: { ...item.folder, children: newChildren } };
        }
      }
      return item;
    });

    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
    return updatedPreset;
  };

  const duplicatePreset = useCallback(
    (presetId: string | null) => {
      const list = usePresetCatalog.getState().presets;
      let presetToDuplicate: Preset | null = null;
      let sourceFolderId = null;

      for (const item of list) {
        if (item.preset?.id === presetId) {
          presetToDuplicate = item.preset;
          break;
        }
        if (item.folder) {
          const found = item.folder.children.find((p) => p.id === presetId);
          if (found) {
            presetToDuplicate = found;
            sourceFolderId = item.folder.id;
            break;
          }
        }
      }

      if (!presetToDuplicate) {
        return null;
      }

      const newPreset: Preset = {
        adjustments: JSON.parse(JSON.stringify(presetToDuplicate.adjustments)),
        id: crypto.randomUUID(),
        name: `${presetToDuplicate.name} Copy`,
        includeMasks: presetToDuplicate.includeMasks,
        includeCropTransform: presetToDuplicate.includeCropTransform,
        presetType: presetToDuplicate.presetType || 'style',
        curvePreset: presetToDuplicate.curvePreset,
        description: presetToDuplicate.description,
        cameraModelRestriction: presetToDuplicate.cameraModelRestriction,
        unavailableReason: presetToDuplicate.unavailableReason,
        leftOut: presetToDuplicate.leftOut,
      };

      let updatedPresets;
      if (sourceFolderId) {
        updatedPresets = list.map((item: UserPreset) => {
          if (item.folder?.id === sourceFolderId) {
            const originalIndex = item.folder.children.findIndex((p) => p.id === presetId);
            const newChildren = [...item.folder.children];
            newChildren.splice(originalIndex + 1, 0, newPreset);
            return { folder: { ...item.folder, children: newChildren } };
          }
          return item;
        });
      } else {
        const originalIndex = list.findIndex((item: UserPreset) => item.preset?.id === presetId);
        updatedPresets = [...list];
        updatedPresets.splice(originalIndex + 1, 0, { preset: newPreset });
      }

      setPresets(updatedPresets);
      savePresetsToBackend(updatedPresets);
      return newPreset;
    },
    [savePresetsToBackend],
  );

  const movePreset = useCallback(
    (presetId: string, targetFolderId: string | null, overId: string | null = null) => {
      let presetToMove: Preset | null = null;
      let sourceFolderId = null;

      for (const item of presets) {
        if (item.preset?.id === presetId) {
          presetToMove = item.preset;
          break;
        }
        if (item.folder) {
          const found = item.folder.children.find((p) => p.id === presetId);
          if (found) {
            presetToMove = found;
            sourceFolderId = item.folder.id;
            break;
          }
        }
      }

      if (!presetToMove) {
        return;
      }

      let updatedPresets = [...presets];

      if (sourceFolderId) {
        updatedPresets = updatedPresets.map((item: UserPreset) =>
          item.folder?.id === sourceFolderId
            ? { folder: { ...item.folder, children: item.folder.children.filter((p) => p.id !== presetId) } }
            : item,
        );
      } else {
        updatedPresets = updatedPresets.filter((item: UserPreset) => item.preset?.id !== presetId);
      }

      if (targetFolderId) {
        updatedPresets = updatedPresets.map((item: UserPreset) => {
          if (item.folder?.id === targetFolderId) {
            const newChildren = [...item.folder.children];
            if (overId) {
              const overIndex = newChildren.findIndex((p) => p.id === overId);
              if (overIndex !== -1) {
                newChildren.splice(overIndex, 0, presetToMove!);
              } else {
                newChildren.push(presetToMove!);
              }
            } else {
              newChildren.push(presetToMove!);
            }
            return { folder: { ...item.folder, children: newChildren } };
          }
          return item;
        });
      } else {
        if (overId) {
          const overIndex = updatedPresets.findIndex(
            (item) => item.preset?.id === overId || item.folder?.id === overId,
          );
          if (overIndex !== -1) {
            updatedPresets.splice(overIndex, 0, { preset: presetToMove });
          } else {
            updatedPresets.push({ preset: presetToMove });
          }
        } else {
          updatedPresets.push({ preset: presetToMove });
        }
      }

      setPresets(updatedPresets);
      savePresetsToBackend(updatedPresets);
    },
    [presets, savePresetsToBackend],
  );

  const reorderItems = useCallback(
    (activeId: string, overId: string) => {
      setPresets((currentPresets: Array<UserPreset>) => {
        const getIndex = (arr: Array<UserPreset>, id: string) =>
          arr.findIndex((item: UserPreset) => item.preset?.id === id || item.folder?.id === id || item?.id === id);

        const activeRootIndex = getIndex(currentPresets, activeId);
        const overRootIndex = getIndex(currentPresets, overId);

        if (activeRootIndex !== -1 && overRootIndex !== -1) {
          const newPresets: Array<UserPreset> = arrayMove(currentPresets, activeRootIndex, overRootIndex);
          savePresetsToBackend(newPresets);
          return newPresets;
        }

        for (const item of currentPresets) {
          if (item.folder) {
            const activeChildIndex = getIndex(item.folder.children, activeId);
            const overChildIndex = getIndex(item.folder.children, overId);

            if (activeChildIndex !== -1 && overChildIndex !== -1) {
              const folderId = item.folder.id;
              const newPresets = currentPresets.map((p: UserPreset) => {
                if (p.folder && p.folder.id === folderId) {
                  return {
                    folder: {
                      ...p.folder,
                      children: arrayMove(p.folder.children, activeChildIndex, overChildIndex),
                    },
                  };
                }
                return p;
              });
              savePresetsToBackend(newPresets);
              return newPresets;
            }
          }
        }

        return currentPresets;
      });
    },
    [savePresetsToBackend],
  );

  const sortAllPresetsAlphabetically = useCallback(() => {
    setPresets((currentPresets) => {
      const newPresets: Array<UserPreset> = JSON.parse(JSON.stringify(currentPresets));
      const sortOptions: Intl.CollatorOptions = { numeric: true, sensitivity: 'base' };

      newPresets.forEach((item: UserPreset) => {
        if (item.folder && item.folder.children) {
          item.folder.children.sort((a, b) => a.name.localeCompare(b.name, undefined, sortOptions));
        }
      });

      const folders = newPresets.filter((item: UserPreset) => item.folder);
      const rootPresets = newPresets.filter((item: UserPreset) => item.preset);

      folders.sort((a, b) => a.folder!.name!.localeCompare(b.folder!.name!, undefined, sortOptions));
      rootPresets.sort((a, b) => a.preset!.name.localeCompare(b.preset!.name, undefined, sortOptions));

      const sortedPresets = [...folders, ...rootPresets];

      savePresetsToBackend(sortedPresets);
      return sortedPresets;
    });
  }, [savePresetsToBackend]);

  const importPresetsFromFile = useCallback(
    async (filePath: string) => {
      setIsLoading(true);
      try {
        await flushCatalogWrites();
        const updatedPresetList: UserPreset[] = await invoke(Invokes.HandleImportPresetsFromFile, { filePath });
        setPresets(updatedPresetList);
      } catch (error) {
        console.error('Failed to import presets from file:', error);
        throw error;
      } finally {
        setIsLoading(false);
      }
    },
    [setPresets],
  );

  const importLegacyPresetsFromFile = useCallback(
    async (filePath: string) => {
      setIsLoading(true);
      try {
        await flushCatalogWrites();
        const updatedPresetList: Array<UserPreset> = await invoke(Invokes.HandleImportLegacyPresetsFromFile, {
          filePath,
        });
        setPresets(updatedPresetList);
      } catch (error) {
        console.error('Failed to import legacy presets from file:', error);
        throw error;
      } finally {
        setIsLoading(false);
      }
    },
    [setPresets],
  );

  const importPresetsFromFiles = useCallback(
    async (filePaths: Array<string>): Promise<PresetImportResult> => {
      setIsLoading(true);
      try {
        await flushCatalogWrites();
        const result: PresetImportResult = await invoke(Invokes.HandleImportPresetsFromFiles, { filePaths });
        setPresets(result.presets);
        return result;
      } catch (error) {
        console.error('Failed to import presets from files:', error);
        throw error;
      } finally {
        setIsLoading(false);
      }
    },
    [setPresets],
  );

  const exportPresetsToFile = useCallback(async (presetsToExport: UserPreset[], filePath: string) => {
    try {
      await invoke(Invokes.HandleExportPresetsToFile, { presetsToExport, filePath });
    } catch (error) {
      console.error('Failed to export presets to file:', error);
      throw error;
    }
  }, []);

  return {
    addCurvePreset,
    addFolder,
    addPreset,
    configurePreset,
    deleteItem,
    duplicatePreset,
    exportPresetsToFile,
    hasCurveChanges,
    importPresetsFromFile,
    importPresetsFromFiles,
    importLegacyPresetsFromFile,
    isLoading,
    movePreset,
    overwritePreset,
    presets,
    refreshPresets: loadPresets,
    renameItem,
    reorderItems,
    sortAllPresetsAlphabetically,
    toggleFavorite,
  };
}
