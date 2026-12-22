import { snapshotLibraryMetadata, showFilterExitUndo, filterExitScope } from '../utils/filterExitUndo';
import { useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useLibraryStore } from '../store/useLibraryStore';
import { canvasToolState, useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { isProjectPath, photoEditorImage, videoKind } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { ImageFile, ImageFlag, AlbumItem, Album, AlbumGroup, type FolderNode } from '../types/library';
import { LibraryDisplayMode, LibraryViewMode } from '../types/settings';
import { cullingPanePaths } from '../utils/cullingPanes';
import { globalImageCache } from '../utils/ImageLRUCache';
import { useSettingsStore } from '../store/useSettingsStore';
import { computeCurrentSortedLibrary } from './useSortedLibrary';
import { expandStackPaths } from '../utils/photoStacks';
import { expandGroupedPaths } from '../utils/imageGrouping';
import { applyTagChange, type TagChange } from '../utils/tagChange';
import { getReferenceLabel, isReferenceCandidate } from '../utils/referenceView';
import { getImageFlag, restoreFlags, toggledFlag, withFlag } from '../utils/imageFlags';
import { editAlbumTree } from '../utils/albums';
import {
  afterPendingLibraryMetadataWrites,
  enqueueLibraryMetadataWrite,
  getPendingLibraryVisibleOrder,
} from '../utils/libraryMetadataWrites';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { getGroupingMode } from '../utils/groupingMode';

const resolveTargetPaths = (paths?: string[], exact = false) => {
  const { multiSelectedPaths, imageList, cullingPanePaths: shownPanes } = useLibraryStore.getState();
  const selectedImage = photoEditorImage();

  const inCullingPanes =
    useUIStore.getState().activeView === 'library' &&
    useSettingsStore.getState().appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull;
  const shownSelection = inCullingPanes ? (shownPanes ?? cullingPanePaths(multiSelectedPaths)) : multiSelectedPaths;

  const selectedPaths = (
    paths || (shownSelection.length > 0 ? shownSelection : selectedImage ? [selectedImage.path] : [])
  ).filter((path) => !isProjectPath(path));

  // `exact`: the caller named every file it means, so RAW+JPEG groups and stacks are not widened.
  if (exact) return { selectedPaths, applyToStack: false, expandedPaths: [...new Set(selectedPaths)] };

  const groupingMode = getGroupingMode();
  const applyToStack = useLibraryStore.getState().applyMetadataToStack;
  const stackPaths = applyToStack ? expandStackPaths(imageList, selectedPaths) : selectedPaths;
  return {
    selectedPaths,
    applyToStack,
    expandedPaths: [
      ...new Set([
        ...stackPaths.filter((p) => imageList.find((i) => i.path === p)?.stack),
        ...expandGroupedPaths(
          imageList,
          stackPaths.filter((p) => !imageList.find((i) => i.path === p)?.stack),
          groupingMode,
        ),
      ]),
    ],
  };
};
// Drops the photo held open in the editor session; the library selection stays as it is.
export const clearOpenEditorImage = () => {
  if (videoKind() === 'project') return;

  useEditorStore.getState().setEditor({
    selectedImage: null,
    finalPreviewUrl: null,
    uncroppedAdjustedPreviewUrl: null,
    histogram: null,
    waveform: null,
    activeMaskId: null,
    activeMaskContainerId: null,
    activeAiPatchContainerId: null,
    activeAiSubMaskId: null,
    ...canvasToolState(),
    activeRelightLightId: null,
  });
};

export const clearLibrarySelection = () => {
  useLibraryStore.getState().setLibrary({
    multiSelectedPaths: [],
    libraryActivePath: null,
    selectionAnchorPath: null,
  });

  clearOpenEditorImage();
};

function trackMetadataExit(paths: string[]) {
  let metadata = snapshotLibraryMetadata(paths);
  let hiddenPaths: string[] = [];
  const visiblePaths = () => new Set(computeCurrentSortedLibrary().map((image) => image.path));
  return {
    capture: (apply: () => () => void) => {
      metadata = snapshotLibraryMetadata(paths);
      const before = visiblePaths();
      const undo = apply();
      const after = visiblePaths();
      hiddenPaths = paths.filter((path) => before.has(path) && !after.has(path));
      return undo;
    },
    snapshot: () => ({ metadata, hiddenPaths }),
  };
}

export const advanceWhenSaved = (
  changedPaths: string[],
  undoSnapshot?: ReturnType<typeof trackMetadataExit>['snapshot'],
): { visibleOrder: readonly ImageFile[]; onSaved?: () => void } => {
  const before = getPendingLibraryVisibleOrder() ?? computeCurrentSortedLibrary();
  const { activeView, cullingModalState, libraryPresentation } = useUIStore.getState();
  const selection = [...useLibraryStore.getState().multiSelectedPaths];
  const scope = filterExitScope();
  const activePath =
    activeView === 'editor'
      ? (useEditorStore.getState().selectedImage?.path ?? null)
      : useLibraryStore.getState().libraryActivePath;

  if (!activePath || !changedPaths.includes(activePath) || cullingModalState.isOpen || libraryPresentation) {
    return { visibleOrder: before };
  }

  return {
    visibleOrder: before,
    onSaved: () => {
      const ui = useUIStore.getState();
      const currentPath =
        activeView === 'editor'
          ? useEditorStore.getState().selectedImage?.path
          : useLibraryStore.getState().libraryActivePath;
      if (
        filterExitScope() !== scope ||
        ui.activeView !== activeView ||
        ui.cullingModalState.isOpen ||
        ui.libraryPresentation ||
        currentPath !== activePath
      )
        return;
      const undo = undoSnapshot?.();
      if (undo && !undo.hiddenPaths.includes(activePath)) return;
      const after = computeCurrentSortedLibrary();

      const visible = new Set(after.map((img) => img.path));
      const activeIndex = before.findIndex((img) => img.path === activePath);
      if (activeIndex === -1 || visible.has(activePath)) return;
      if (undo) {
        const hiddenCount = undo.hiddenPaths.filter((path) => !visible.has(path)).length;
        showFilterExitUndo(activePath, hiddenCount, undo.metadata, selection);
      }

      const next =
        before.slice(activeIndex + 1).find((img) => visible.has(img.path)) ??
        before
          .slice(0, activeIndex)
          .reverse()
          .find((img) => visible.has(img.path));

      if (next) {
        useLibraryStore.getState().setLibrary({
          libraryActivePath: next.path,
          multiSelectedPaths: [next.path],
          selectionAnchorPath: next.path,
        });
        useUIStore.getState().imageSelectHandler?.(next.path, activeView === 'editor');
      } else if (activeView === 'library') {
        clearLibrarySelection();
      }
    },
  };
};

const applyWithAutoAdvance = (changedPaths: string[], apply: () => void) => {
  const { onSaved } = advanceWhenSaved(changedPaths);
  apply();
  if (onSaved) afterPendingLibraryMetadataWrites(onSaved);
};

export function useLibraryActions(handleImageSelect?: (path: string, openInEditor?: boolean) => void) {
  const handleRate = useCallback((newRating: number, paths?: string[], toggle = true) => {
    if (!guardOfflineCommand(Invokes.SetRatingForPaths)) return;
    const { imageRatings, imageList, setLibrary } = useLibraryStore.getState();

    const { selectedPaths, expandedPaths: pathsToRate, applyToStack } = resolveTargetPaths(paths);
    if (selectedPaths.length === 0) return;

    const isRejected = getImageFlag(imageList, selectedPaths[0]) === ImageFlag.Reject;
    const currentRating = imageRatings[selectedPaths[0]] || 0;
    const finalRating = toggle && newRating === currentRating && !isRejected ? 0 : newRating;

    const exit = trackMetadataExit(pathsToRate);
    enqueueLibraryMetadataWrite({
      apply: () =>
        exit.capture(() => {
          const previous = useLibraryStore.getState();
          setLibrary((state) => {
            const newRatings = { ...state.imageRatings };
            pathsToRate.forEach((p) => {
              newRatings[p] = finalRating;
            });
            if (finalRating > 0) {
              return {
                imageRatings: newRatings,
                imageList: withFlag(state.imageList, pathsToRate, null, ImageFlag.Reject),
              };
            }
            return { imageRatings: newRatings };
          });
          return () => {
            setLibrary((state) => {
              const ratings = { ...state.imageRatings };
              for (const path of pathsToRate) {
                if (Object.hasOwn(previous.imageRatings, path)) ratings[path] = previous.imageRatings[path];
                else delete ratings[path];
              }
              return {
                imageRatings: ratings,
                imageList: restoreFlags(state.imageList, previous.imageList, pathsToRate),
              };
            });
          };
        }),
      save: () =>
        invoke(Invokes.SetRatingForPaths, {
          paths: pathsToRate,
          rating: finalRating,
          ...(applyToStack ? { applyToStack: true } : {}),
        }),
      ...advanceWhenSaved(pathsToRate, exit.snapshot),
      onError: (err) => {
        console.error(err);
        toast.error(`Failed to apply rating: ${err}`);
      },
    });
  }, []);

  const handleSetFlag = useCallback((flag: ImageFlag | null, paths?: string[], options?: { exact?: boolean }) => {
    if (!guardOfflineCommand(Invokes.SetFlagForPaths)) return;
    const { expandedPaths, applyToStack } = resolveTargetPaths(paths, options?.exact);
    if (expandedPaths.length === 0) return;

    const { setLibrary } = useLibraryStore.getState();
    const exit = trackMetadataExit(expandedPaths);
    enqueueLibraryMetadataWrite({
      apply: () =>
        exit.capture(() => {
          const { imageList: previous } = useLibraryStore.getState();
          setLibrary((state) => ({
            imageList: withFlag(state.imageList, expandedPaths, flag),
          }));
          return () =>
            setLibrary((state) => ({
              imageList: restoreFlags(state.imageList, previous, expandedPaths),
            }));
        }),
      save: () =>
        invoke(Invokes.SetFlagForPaths, {
          paths: expandedPaths,
          flag,
          ...(applyToStack ? { applyToStack: true } : {}),
        }),
      ...advanceWhenSaved(expandedPaths, exit.snapshot),
      onError: (err) => {
        console.error(err);
        toast.error(`Failed to update flag: ${err}`);
      },
    });
  }, []);

  const handleToggleFlag = useCallback(
    (flag: ImageFlag, paths?: string[]) => {
      const { selectedPaths } = resolveTargetPaths(paths);
      if (selectedPaths.length === 0) return;

      const { imageList } = useLibraryStore.getState();
      handleSetFlag(toggledFlag(getImageFlag(imageList, selectedPaths[0]), flag), selectedPaths);
    },
    [handleSetFlag],
  );

  const handleSetColorLabel = useCallback((color: string | null, paths?: string[]) => {
    if (!guardOfflineCommand(Invokes.SetColorLabelForPaths)) return;
    const { libraryActivePath, imageList, setLibrary } = useLibraryStore.getState();
    const selectedImage = photoEditorImage();

    const { selectedPaths, expandedPaths: pathsToUpdate } = resolveTargetPaths(paths);
    if (selectedPaths.length === 0) return;

    const primaryPath = paths ? selectedPaths[0] : selectedImage?.path || libraryActivePath;
    const primaryImage = imageList.find((img: ImageFile) => img.path === primaryPath);
    let currentColor = null;
    if (primaryImage && primaryImage.tags) {
      const colorTag = primaryImage.tags.find((tag: string) => tag.startsWith('color:'));
      if (colorTag) currentColor = colorTag.substring(6);
    }
    const finalColor = color !== null && color === currentColor ? null : color;

    const exit = trackMetadataExit(pathsToUpdate);
    enqueueLibraryMetadataWrite({
      apply: () =>
        exit.capture(() => {
          const pathSet = new Set(pathsToUpdate);
          const previous = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image.tags]));
          setLibrary((state) => ({
            imageList: state.imageList.map((image) => {
              if (!pathSet.has(image.path)) return image;
              const tags = (image.tags ?? []).filter((tag) => !tag.startsWith('color:'));
              if (finalColor) tags.push(`color:${finalColor}`);
              return { ...image, tags };
            }),
          }));
          return () =>
            setLibrary((state) => ({
              imageList: state.imageList.map((image) =>
                pathSet.has(image.path) ? { ...image, tags: previous.get(image.path) ?? null } : image,
              ),
            }));
        }),
      save: () => invoke(Invokes.SetColorLabelForPaths, { paths: pathsToUpdate, color: finalColor }),
      ...advanceWhenSaved(pathsToUpdate, exit.snapshot),
      onError: (error) => {
        toast.error(`Failed to set color label: ${error}`);
      },
    });
  }, []);

  const handleTagsChanged = useCallback((changedPaths: string[], change: TagChange, failedPaths: string[] = []) => {
    if (!guardOfflineCommand(Invokes.AddTagForPaths)) return;
    const { imageList } = useLibraryStore.getState();
    const groupingMode = getGroupingMode();
    const failed = new Set(failedPaths);
    const pathsToUpdate = expandGroupedPaths(imageList, changedPaths, groupingMode).filter((path) => !failed.has(path));
    if (pathsToUpdate.length === 0) return;
    const pathSet = new Set(pathsToUpdate);

    applyWithAutoAdvance(pathsToUpdate, () =>
      useLibraryStore.getState().setLibrary((state) => ({
        imageList: state.imageList.map((image) =>
          pathSet.has(image.path) ? { ...image, tags: applyTagChange(image.tags, change) } : image,
        ),
      })),
    );
  }, []);

  const handleUpdateExif = useCallback(async (paths: Array<string> | undefined, updates: Record<string, string>) => {
    if (!guardOfflineCommand(Invokes.UpdateExifFields)) return;
    const { multiSelectedPaths, setLibrary } = useLibraryStore.getState();
    const { selectedImage, setEditor } = useEditorStore.getState();

    const pathsToUpdate =
      paths && paths.length > 0
        ? paths
        : multiSelectedPaths.length > 0
          ? multiSelectedPaths
          : selectedImage
            ? [selectedImage.path]
            : [];
    if (pathsToUpdate.length === 0) return;

    const physicalPathsSet = new Set(pathsToUpdate.map((p) => p.split('?vc=')[0]));
    const physicalPathsArray = Array.from(physicalPathsSet);

    try {
      await invoke(Invokes.UpdateExifFields, {
        paths: physicalPathsArray,
        updates,
      });

      setEditor((state) => {
        if (!state.selectedImage || !physicalPathsSet.has(state.selectedImage.path.split('?vc=')[0])) return state;
        return {
          selectedImage: {
            ...state.selectedImage,
            exif: { ...(state.selectedImage.exif || {}), ...updates },
          },
        };
      });

      // Keep the EXIF index and any EXIF carried by library entries in sync.
      setLibrary((state) => {
        const exifByPath = { ...state.exifByPath };
        const imageList = state.imageList.map((img) => {
          if (!physicalPathsSet.has(img.path.split('?vc=')[0])) return img;
          exifByPath[img.path] = { ...(exifByPath[img.path] || img.exif || {}), ...updates };
          return { ...img, exif: { ...(img.exif || {}), ...updates } };
        });
        return { exifByPath, imageList };
      });

      pathsToUpdate.forEach((p) => {
        const cached = globalImageCache.get(p);
        if (cached && cached.selectedImage) {
          globalImageCache.set(p, {
            ...cached,
            selectedImage: {
              ...cached.selectedImage,
              exif: { ...(cached.selectedImage.exif || {}), ...updates },
            },
          });
        }
      });
    } catch (err) {
      toast.error(`Failed to update metadata: ${err}`);
    }
  }, []);

  const handleClearSelection = useCallback(() => {
    const activeView = useUIStore.getState().activeView;
    const { selectedImage } = useEditorStore.getState();

    if (activeView === 'editor' && selectedImage) {
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: [selectedImage.path],
        libraryActivePath: selectedImage.path,
        selectionAnchorPath: selectedImage.path,
      });
    } else {
      clearLibrarySelection();
    }
  }, []);

  const handleMultiSelectClick = useCallback(
    (
      path: string,
      event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>,
      options: {
        onSimpleClick(p: string, isAlreadySelected: boolean): void;
        updateLibraryActivePath: boolean;
        shiftAnchor: string | null;
        visibleImagePaths?: string[];
      },
    ) => {
      const libraryState = useLibraryStore.getState();
      const { multiSelectedPaths, setLibrary } = libraryState;
      const { ctrlKey, metaKey, shiftKey } = event;
      const isCtrlPressed = ctrlKey || metaKey;
      const { shiftAnchor, onSimpleClick, updateLibraryActivePath } = options;

      const isAlreadySelected = multiSelectedPaths.includes(path);

      if (shiftKey && shiftAnchor) {
        const settings = useSettingsStore.getState();
        // The grid supplies its rendered order, including folder grouping and collapsed sections.
        const rangePaths =
          settings.appSettings?.libraryViewMode === LibraryViewMode.Recursive && options.visibleImagePaths
            ? options.visibleImagePaths
            : computeCurrentSortedLibrary().map((image) => image.path);
        const anchorIndex = rangePaths.indexOf(shiftAnchor);
        const currentIndex = rangePaths.indexOf(path);

        if (currentIndex !== -1) {
          // If the old anchor is no longer visible (for example, its folder was
          // collapsed), treat this click as a one-item range and reset the anchor.
          const start = anchorIndex === -1 ? currentIndex : Math.min(anchorIndex, currentIndex);
          const end = anchorIndex === -1 ? currentIndex : Math.max(anchorIndex, currentIndex);
          const range = rangePaths.slice(start, end + 1);
          const baseSelection = isCtrlPressed ? multiSelectedPaths : [];
          const newSelection = Array.from(new Set([...baseSelection, ...range]));

          setLibrary({
            multiSelectedPaths: newSelection,
            selectionAnchorPath: path,
          });
          if (updateLibraryActivePath) setLibrary({ libraryActivePath: path });
        }
      } else if (isCtrlPressed) {
        const newSelection = new Set(multiSelectedPaths);
        if (newSelection.has(path)) newSelection.delete(path);
        else newSelection.add(path);

        const newSelectionArray = Array.from(newSelection);
        setLibrary({
          multiSelectedPaths: newSelectionArray,
          selectionAnchorPath: path,
        });

        if (updateLibraryActivePath) {
          if (newSelectionArray.includes(path)) setLibrary({ libraryActivePath: path });
          else if (newSelectionArray.length > 0)
            setLibrary({
              libraryActivePath: newSelectionArray[newSelectionArray.length - 1],
            });
          else setLibrary({ libraryActivePath: null });
        }
      } else {
        onSimpleClick(path, isAlreadySelected);
      }
    },
    [],
  );

  const handleLibraryImageSingleClick = useCallback(
    (path: string, event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>, visibleImagePaths?: string[]) => {
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? libraryActivePath,
        updateLibraryActivePath: true,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (isAlreadySelected) {
            setLibrary({ libraryActivePath: p, selectionAnchorPath: p });
          } else {
            setLibrary({
              multiSelectedPaths: [p],
              libraryActivePath: p,
              selectionAnchorPath: p,
            });
          }
          if (handleImageSelect) {
            handleImageSelect(p, false);
          }
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const handleImageClick = useCallback(
    (path: string, event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>, visibleImagePaths?: string[]) => {
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      const { selectedImage, referenceView, dispatchReferenceView } = useEditorStore.getState();
      const inEditor = !!selectedImage;

      if (inEditor && referenceView.isChooserOpen) {
        if (isReferenceCandidate(referenceView, path, selectedImage.path)) {
          dispatchReferenceView({
            image: { label: getReferenceLabel(path), path },
            type: 'set-reference',
          });
        }
        return;
      }

      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? (inEditor ? selectedImage.path : libraryActivePath),
        updateLibraryActivePath: !inEditor,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (!isAlreadySelected) {
            setLibrary({ multiSelectedPaths: [p] });
          }
          if (handleImageSelect) handleImageSelect(p);
          setLibrary({ selectionAnchorPath: p });
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const refreshAllFolderTrees = useCallback(async () => {
    const { rootPaths, expandedFolders, setLibrary } = useLibraryStore.getState();
    const { appSettings } = useSettingsStore.getState();

    const showImageCounts = appSettings?.enableFolderImageCounts ?? false;
    const pinnedFolders = appSettings?.pinnedFolders || [];
    const expandedArray = Array.from(expandedFolders);

    try {
      const updates: { folderTrees?: FolderNode[]; pinnedFolderTrees?: FolderNode[] } = {};

      if (rootPaths && rootPaths.length > 0) {
        const treesData = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
          paths: rootPaths,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.folderTrees = treesData;
      } else {
        updates.folderTrees = [];
      }

      if (pinnedFolders && pinnedFolders.length > 0) {
        const pinnedTreesData = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
          paths: pinnedFolders,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.pinnedFolderTrees = pinnedTreesData;
      } else {
        updates.pinnedFolderTrees = [];
      }

      if (Object.keys(updates).length > 0) {
        setLibrary(updates);
      }
    } catch (err) {
      console.error('Failed to refresh folder trees:', err);
    }
  }, []);

  const handleTogglePinFolder = useCallback(async (path: string) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    const { expandedFolders, setLibrary } = useLibraryStore.getState();
    if (!appSettings) return;

    const currentPins = appSettings.pinnedFolders || [];
    const isPinned = currentPins.includes(path);
    const newPins = isPinned
      ? currentPins.filter((p: string) => p !== path)
      : [...currentPins, path].sort((a, b) => a.localeCompare(b));

    handleSettingsChange({ ...appSettings, pinnedFolders: newPins });

    try {
      const trees = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
        paths: newPins,
        expandedFolders: Array.from(expandedFolders),
        showImageCounts: appSettings.enableFolderImageCounts ?? false,
      });
      setLibrary({ pinnedFolderTrees: trees });
    } catch (err) {
      toast.error(`Failed to refresh pinned folders: ${err}`);
    }
  }, []);

  const handleCreateAlbumItem = useCallback(async (name: string, type: 'album' | 'group') => {
    const { albumActionTarget } = useUIStore.getState();

    const newItem: AlbumItem =
      type === 'album'
        ? ({
            type: 'album',
            id: crypto.randomUUID(),
            name,
            images: [],
          } as Album)
        : ({
            type: 'group',
            id: crypto.randomUUID(),
            name,
            children: [],
          } as AlbumGroup);

    const findNode = (nodes: AlbumItem[], id: string): AlbumItem | undefined => {
      for (const n of nodes) {
        if (n.id === id) return n;
        if (n.type === 'group') {
          const found = findNode((n as AlbumGroup).children, id);
          if (found) return found;
        }
      }
      return undefined;
    };

    const findParentId = (nodes: AlbumItem[], childId: string, parentId: string | null): string | null | undefined => {
      for (const n of nodes) {
        if (n.id === childId) return parentId;
        if (n.type === 'group') {
          const found = findParentId((n as AlbumGroup).children, childId, n.id);
          if (found !== undefined) return found;
        }
      }
      return undefined;
    };

    const insert = (nodes: AlbumItem[], target: string | null): boolean => {
      if (!target) {
        nodes.push(newItem);
        return true;
      }
      for (const n of nodes) {
        if (n.id === target && n.type === 'group') {
          (n as AlbumGroup).children.push(newItem);
          return true;
        } else if (n.type === 'group') {
          if (insert((n as AlbumGroup).children, target)) return true;
        }
      }
      return false;
    };

    try {
      const created = await editAlbumTree((newTree) => {
        let actualTarget = albumActionTarget;
        if (actualTarget) {
          const targetNode = findNode(newTree, actualTarget);
          if (targetNode && targetNode.type !== 'group') {
            const pId = findParentId(newTree, actualTarget, null);
            actualTarget = pId === undefined ? null : pId;
          }
        }
        return insert(newTree, actualTarget);
      });
      if (!created) throw new Error('The target group was removed. Choose another location and retry.');
    } catch (err) {
      toast.error(`Failed to create: ${err}`);
    }
  }, []);

  const handleRenameAlbumItem = useCallback(async (newName: string) => {
    const { albumActionTarget } = useUIStore.getState();
    if (!albumActionTarget) return;

    const rename = (nodes: AlbumItem[]) => {
      for (const n of nodes) {
        if (n.id === albumActionTarget) {
          n.name = newName;
          return true;
        }
        if (n.type === 'group' && rename((n as AlbumGroup).children)) return true;
      }
      return false;
    };

    try {
      await editAlbumTree(rename);
    } catch (err) {
      toast.error(`Failed to rename: ${err}`);
    }
  }, []);

  return {
    handleRate,
    handleSetFlag,
    handleToggleFlag,
    handleSetColorLabel,
    handleTagsChanged,
    handleUpdateExif,
    handleClearSelection,
    handleLibraryImageSingleClick,
    handleImageClick,
    refreshAllFolderTrees,
    handleTogglePinFolder,
    handleCreateAlbumItem,
    handleRenameAlbumItem,
  };
}
