import { refreshAlbumTree, removePathsFromAlbum } from '../utils/albums';
import { isImmichAlbumId } from '../utils/immichApi';
import { createElement, useCallback } from 'react';
import i18n from 'i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { findAlbumItem, useLibraryStore } from '../store/useLibraryStore';
import { isLibraryViewId, isPathsViewId } from '../store/useNavigatorStore';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import {
  canOpenInEditor,
  followProjectCopy,
  followProjectDelete,
  followProjectMove,
  followProjectRename,
  photoEditorImage,
} from '../store/videoIntegration';
import type { MoveOutcome } from '../store/useVideoStore';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { ImageFlag, type ImageFile } from '../types/library';
import { Invokes } from '../types/invokes';
import { Status } from '../types/export';
import UndoToast from '../components/ui/UndoToast';
import { RenameOptions, RenameOutcome, pathMapper } from '../utils/batchRename';
import { trashOrAskPermanent, type DeleteOutcome } from '../utils/permanentDelete';
import { planDeleteChoices, type DeleteChoice } from '../utils/deleteChoices';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { guardPendingValues } from '../utils/rapidroom/pendingValues';
import { noteGonePhotos, trackPhotoMove } from '../utils/filterExitUndo';
import { forgetLibraryChanges } from '../utils/libraryUndo';
import { pasteFiles } from '../utils/rapidroom/pasteFiles';
import { libraryMetadataWritesSaved } from '../utils/libraryMetadataWrites';
import { holdEditorSaves } from '../utils/editorAutosave';
import { globalImageCache } from '../utils/ImageLRUCache';
import { moveWithEdits } from '../utils/rapidroom/moveWithEdits';
import { computeCurrentSortedLibrary } from './useSortedLibrary';

interface ImportSettings {
  dateFolderFormat: string;
  deleteAfterImport: boolean;
  filenameTemplate: string;
  organizeByDate: boolean;
}

export const transferFiles = async (
  kind: JobKind.Copy | JobKind.Move,
  sourcePaths: string[],
  destinationFolder: string,
  onMoved?: (outcome: MoveOutcome) => void,
) => {
  if (!guardOfflineCommand(kind === JobKind.Copy ? Invokes.CopyFiles : Invokes.MoveFiles)) return [];
  return useProcessStore
    .getState()
    .runJob(kind, { progress: { total: sourcePaths.length }, detail: destinationFolder }, () =>
      kind === JobKind.Copy
        ? followProjectCopy(sourcePaths, () => invoke(Invokes.CopyFiles, { sourcePaths, destinationFolder }))
        : trackPhotoMove(
            followProjectMove(sourcePaths, () =>
              moveWithEdits(
                sourcePaths,
                () => invoke<MoveOutcome>(Invokes.MoveFiles, { sourcePaths, destinationFolder }),
                ({ moved }) => moved,
              ),
            ),
          ).then(async (res) => {
            onMoved?.(res);
            await refreshAlbumTree();
            if (res.error) throw res.error;
            return res.moved;
          }),
    );
};

// A hung mount can block the check; the dialog only loses its network note then.
interface DeleteOptions {
  includeAssociated: boolean;
  /** A choice from the delete dialog, with exactly the files it listed. */
  choice?: DeleteChoice;
  expectedFiles?: Array<string>;
}

const NETWORK_CHECK_TIMEOUT_MS = 1500;

const isOnNetworkShare = (paths: string[]) => {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<boolean>((resolve) => {
    timer = setTimeout(() => resolve(false), NETWORK_CHECK_TIMEOUT_MS);
  });
  return Promise.race([invoke<boolean>('paths_on_network_share', { paths }).catch(() => false), timeout]).finally(() =>
    clearTimeout(timer),
  );
};

// Deleting an image also deletes its virtual copies.
const isDeletedFrom = (deletedPaths: Array<string>, path: string) =>
  deletedPaths.includes(path) || deletedPaths.includes(path.split('?vc=')[0]);

const withoutExtension = (path: string) => path.replace(/\.[^./\\]*$/, '');

export function useFileOperations(
  refreshImageList: () => Promise<void>,
  refreshAllFolderTrees: () => Promise<void>,
  handleImageSelect: (path: string, openInEditor?: boolean) => void | Promise<void>,
  handleBackToLibrary: () => void | Promise<void>,
  sortedImageList: ImageFile[],
) {
  const { t } = useTranslation();

  const getParentDir = (filePath: string): string => {
    const separator = filePath.includes('/') ? '/' : '\\';
    const lastSeparatorIndex = filePath.lastIndexOf(separator);
    if (lastSeparatorIndex === -1) return '';
    return filePath.substring(0, lastSeparatorIndex);
  };

  const executeDelete = useCallback(
    async (pathsToDelete: Array<string>, options: DeleteOptions = { includeAssociated: false }) => {
      if (!guardOfflineCommand('delete_files_from_disk')) return;
      if (!pathsToDelete || pathsToDelete.length === 0) return;

      const { libraryActivePath, imageList, setLibrary } = useLibraryStore.getState();
      const listed = imageList.map((image) => image.path);
      const selectedImage = photoEditorImage();
      const { activeView } = useUIStore.getState(); // <-- Check active view

      // Determine the active path based on the current view
      const activePath = selectedImage && activeView === 'editor' ? selectedImage.path : libraryActivePath;

      // A delete choice (#748) trashes the files its dialog listed, which can keep the selected
      // photo (RAW only, derivatives only) and take others.
      const removedPaths = options.choice ? (options.expectedFiles ?? []) : pathsToDelete;

      const selectAfterDelete = async (deletedPaths: Array<string>) => {
        if (deletedPaths.length === 0) return;
        let nextImagePath: string | null = null;
        const isDeleted = (path: string) => isDeletedFrom(deletedPaths, path);
        const shownPaths = new Set(computeCurrentSortedLibrary().map((image) => image.path));
        const isNextCandidate = (path: string) =>
          !isDeleted(path) && shownPaths.has(path) && (activeView !== 'editor' || canOpenInEditor(path));

        if (activePath) {
          const physicalPath = activePath.split('?vc=')[0];
          const isActiveImageDeleted = deletedPaths.some((p) => p === activePath || p === physicalPath);

          if (isActiveImageDeleted) {
            const currentIndex = sortedImageList.findIndex((img) => img.path === activePath);
            if (currentIndex !== -1) {
              const nextCandidate = sortedImageList.slice(currentIndex + 1).find((img) => isNextCandidate(img.path));

              if (nextCandidate) {
                nextImagePath = nextCandidate.path;
              } else {
                const prevCandidate = sortedImageList
                  .slice(0, currentIndex)
                  .reverse()
                  .find((img) => isNextCandidate(img.path));

                if (prevCandidate) {
                  nextImagePath = prevCandidate.path;
                }
              }
            }
          } else {
            nextImagePath = activePath;
          }
        }

        if (selectedImage && activeView === 'editor') {
          const physicalPath = selectedImage.path.split('?vc=')[0];
          const isFileBeingEditedDeleted = deletedPaths.some((p) => p === selectedImage.path || p === physicalPath);

          if (isFileBeingEditedDeleted) {
            if (nextImagePath) {
              await handleImageSelect(nextImagePath);
            } else {
              await handleBackToLibrary();
            }
          }
        } else {
          if (nextImagePath) {
            setLibrary({ multiSelectedPaths: [nextImagePath], libraryActivePath: nextImagePath });
          } else {
            setLibrary({ multiSelectedPaths: [], libraryActivePath: null });
          }

          // The user can have opened another photo meanwhile.
          const open = photoEditorImage();
          if (open && isDeleted(open.path)) useEditorStore.getState().setEditor({ selectedImage: null });
        }
      };

      let releaseSaves: Awaited<ReturnType<typeof holdEditorSaves>> | undefined;
      let goneFor: Array<string> = [];
      try {
        releaseSaves = await holdEditorSaves(selectedImage, removedPaths);
        const command = options.includeAssociated ? 'delete_files_with_associated' : 'delete_files_from_disk';
        let kept: Array<string> = [];
        let keptCount = 0;
        const deletedPaths = () => removedPaths.filter((path) => !kept.includes(path));
        await followProjectDelete(
          removedPaths,
          async () => {
            const result = await trashOrAskPermanent(
              'files',
              () =>
                options.choice
                  ? invoke<DeleteOutcome>('delete_files_by_choice', {
                      paths: pathsToDelete,
                      choice: options.choice,
                      expectedFiles: options.expectedFiles ?? [],
                    })
                  : invoke<DeleteOutcome>(command, { paths: pathsToDelete }),
              (outcome) =>
                invoke('delete_files_permanently', {
                  files: outcome.notTrashed,
                  requests: outcome.unfinishedRequests,
                }),
            );
            kept = result.unfinishedRequests;
            keptCount = result.keptCount;
          },
          deletedPaths,
        );
        const originals = deletedPaths().filter((path) => options.includeAssociated && !path.includes('?vc='));
        const stems = new Set(originals.map(withoutExtension));
        const siblings = listed.filter((path) => !path.includes('?vc=') && stems.has(withoutExtension(path)));
        goneFor = [...deletedPaths(), ...siblings];
        noteGonePhotos(goneFor);
        await refreshAlbumTree();
        await refreshImageList();
        if (keptCount > 0) toast.info(t('permanentDelete.kept', { count: keptCount }));
        const isOpenPhotoKept =
          !selectedImage || activeView !== 'editor' || !isDeletedFrom(deletedPaths(), selectedImage.path);
        await selectAfterDelete(deletedPaths());
        if (kept.length > 0 && isOpenPhotoKept) {
          // The user kept some photos the trash refused; leave the selection on them.
          setLibrary({ multiSelectedPaths: kept, libraryActivePath: kept[0] });
        }
      } catch (err) {
        console.error('Failed to delete files:', err);
        toast.error(`Failed to delete files: ${err}`);
      } finally {
        releaseSaves?.((path) => (isDeletedFrom(goneFor, path) ? null : path));
      }
    },
    [refreshImageList, handleBackToLibrary, sortedImageList, handleImageSelect, t],
  );

  const requestDeletePaths = useCallback(
    async (paths: string[], assistantRequest = false) => {
      if (!guardOfflineCommand('delete_files_from_disk')) return;
      const { imageList } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();

      const pathsToDelete = [...paths];
      if (pathsToDelete.length === 0) {
        return;
      }

      const isSingle = pathsToDelete.length === 1;

      const selectionHasVirtualCopies =
        isSingle &&
        !pathsToDelete[0].includes('?vc=') &&
        (assistantRequest || imageList.some((image) => image.path.startsWith(`${pathsToDelete[0]}?vc=`)));

      const modalTitle =
        assistantRequest && isSingle && pathsToDelete[0].includes('?vc=')
          ? 'Delete Virtual Copy?'
          : selectionHasVirtualCopies
            ? 'Delete Image and All Virtual Copies?'
            : 'Confirm Delete';
      const modalMessage = selectionHasVirtualCopies
        ? 'Are you sure you want to permanently delete this image and all of its virtual copies? This action cannot be undone.'
        : isSingle
          ? 'Are you sure you want to permanently delete this image? This action cannot be undone. Right-click for more options (e.g., deleting associated files).'
          : `Are you sure you want to permanently delete these ${pathsToDelete.length} images? This action cannot be undone. Right-click for more options (e.g., deleting associated files).`;
      const confirmText = selectionHasVirtualCopies ? 'Delete All' : 'Delete Selected Only';
      const networkNote = (await isOnNetworkShare(pathsToDelete)) ? `\n\n${t('permanentDelete.networkNote')}` : '';
      const { activeAlbumId, albumTree } = useLibraryStore.getState();
      const activeAlbum = activeAlbumId ? findAlbumItem(albumTree, activeAlbumId) : null;
      const isSmartAlbum =
        activeAlbum?.type === 'smart' || (activeAlbum?.type === 'album' && activeAlbum.kind === 'smart');
      // Library views, smart albums and the duplicates and culling results hold no list to take a photo out of.
      const albumId =
        !assistantRequest &&
        activeAlbumId &&
        !isSmartAlbum &&
        !isImmichAlbumId(activeAlbumId) &&
        !isLibraryViewId(activeAlbumId) &&
        !isPathsViewId(activeAlbumId)
          ? activeAlbumId
          : null;
      const albumNote = albumId ? `\n\n${t('library.delete.albumNote')}` : '';

      // A shot with a RAW+JPEG pair or recorded exports offers which of its files go (#748). In a
      // local album the dialog with "Remove from album" (#637) shows instead.
      let choices: Awaited<ReturnType<typeof planDeleteChoices>> = null;
      try {
        if (!assistantRequest && !albumId) choices = await planDeleteChoices(pathsToDelete);
      } catch (err) {
        toast.error(`Failed to delete files: ${err}`);
        return;
      }
      if (choices) {
        setUI({
          deleteChoicesModalState: {
            choices,
            isOpen: true,
            note: networkNote.trim() || undefined,
            onConfirm: (choice, expectedFiles) =>
              executeDelete(pathsToDelete, { includeAssociated: false, choice, expectedFiles }),
          },
        });
        return;
      }

      setUI({
        confirmModalState: {
          confirmText,
          confirmVariant: 'destructive',
          defaultToSecondary: Boolean(albumId),
          isOpen: true,
          message:
            (assistantRequest
              ? `${modalMessage} Requested item: ${pathsToDelete.map((path) => path.split(/[\\/]/).at(-1)).join(', ')}`
              : modalMessage) +
            networkNote +
            albumNote,
          onConfirm: () => executeDelete(pathsToDelete, { includeAssociated: false }),
          onSecondary: albumId
            ? () =>
                void removePathsFromAlbum(albumId, pathsToDelete).catch((err) =>
                  toast.error(t('contextMenus.toasts.failedRemoveImages', { err })),
                )
            : undefined,
          secondaryText: albumId ? t('library.delete.removeFromAlbum') : undefined,
          title: modalTitle,
        },
      });
    },
    [executeDelete, t],
  );

  const handleDeleteSelected = useCallback(
    () => requestDeletePaths(useLibraryStore.getState().multiSelectedPaths),
    [requestDeletePaths],
  );

  const handleDeleteRejected = useCallback(async () => {
    if (!guardOfflineCommand('delete_files_from_disk') || !guardPendingValues()) return;
    const { imageList } = useLibraryStore.getState();
    const rejectedPaths = imageList.filter((image) => image.flag === ImageFlag.Reject).map((image) => image.path);

    if (rejectedPaths.length === 0) {
      toast.info(t('library.reject.noneToDelete'));
      return;
    }

    const rejectedSet = new Set(rejectedPaths);
    const affectedCopyCount = imageList.filter(
      (image) =>
        image.path.includes('?vc=') && !rejectedSet.has(image.path) && rejectedSet.has(image.path.split('?vc=')[0]),
    ).length;
    const deleteMessage =
      t('library.reject.deleteMessage', { count: rejectedPaths.length }) +
      ((await isOnNetworkShare(rejectedPaths)) ? `\n\n${t('permanentDelete.networkNote')}` : '');

    useUIStore.getState().setUI({
      confirmModalState: {
        confirmText: t('library.reject.deleteConfirm'),
        confirmVariant: 'destructive',
        isOpen: true,
        message:
          affectedCopyCount > 0
            ? `${deleteMessage}\n\n${t('library.reject.virtualCopiesWarning', { count: affectedCopyCount })}`
            : deleteMessage,
        onConfirm: () => executeDelete(rejectedPaths, { includeAssociated: false }),
        title: t('library.reject.deleteTitle'),
      },
    });
  }, [executeDelete, t]);

  const handleCreateFolder = useCallback(
    async (folderName: string) => {
      if (!guardOfflineCommand(Invokes.CreateFolder)) return;
      const { folderActionTarget } = useUIStore.getState();

      if (folderName && folderName.trim() !== '' && folderActionTarget) {
        try {
          await invoke(Invokes.CreateFolder, { path: `${folderActionTarget}/${folderName.trim()}` });
          await refreshAllFolderTrees();
        } catch (err) {
          toast.error(`Failed to create folder: ${err}`);
        }
      }
    },
    [refreshAllFolderTrees],
  );

  const handleRenameFolder = useCallback(
    async (newName: string) => {
      if (!guardOfflineCommand(Invokes.RenameFolder)) return;
      const { folderActionTarget } = useUIStore.getState();
      const { rootPaths, currentFolderPath, setLibrary } = useLibraryStore.getState();
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();

      if (newName && newName.trim() !== '' && folderActionTarget) {
        try {
          const oldPath = folderActionTarget;
          const trimmedNewName = newName.trim();
          const parentDir = getParentDir(oldPath);
          const separator = oldPath.includes('/') ? '/' : '\\';
          const newPath = parentDir ? `${parentDir}${separator}${trimmedNewName}` : trimmedNewName;

          await followProjectRename([oldPath], async () => {
            const rename = () => invoke(Invokes.RenameFolder, { path: oldPath, newName: trimmedNewName });
            await moveWithEdits([oldPath], rename, () => ({ [oldPath]: newPath }));
            return [newPath];
          });
          forgetLibraryChanges();
          await refreshAlbumTree();

          const isInRenamedFolder = (p: string) =>
            p === oldPath || p.startsWith(`${oldPath}/`) || p.startsWith(`${oldPath}\\`);
          const renamePath = (p: string) => (isInRenamedFolder(p) ? newPath + p.slice(oldPath.length) : p);

          const newAppSettings = appSettings ? { ...appSettings } : null;
          let settingsChanged = false;

          if (rootPaths.some(isInRenamedFolder)) {
            const newRoots = rootPaths.map(renamePath);
            setLibrary({ rootPaths: newRoots });
            if (newAppSettings) {
              newAppSettings.rootFolders = newRoots;
              settingsChanged = true;
            }
          }
          if (currentFolderPath && isInRenamedFolder(currentFolderPath)) {
            setLibrary({ currentFolderPath: renamePath(currentFolderPath) });
          } else if (
            currentFolderPath &&
            (currentFolderPath.startsWith('Album: ') ||
              oldPath.startsWith(`${currentFolderPath}/`) ||
              oldPath.startsWith(`${currentFolderPath}\\`))
          ) {
            await refreshImageList();
          }

          const currentPins = appSettings?.pinnedFolders || [];
          if (currentPins.some(isInRenamedFolder)) {
            const newPins = currentPins.map(renamePath).sort((a: string, b: string) => a.localeCompare(b));
            if (newAppSettings) {
              newAppSettings.pinnedFolders = newPins;
              settingsChanged = true;
            }
          }

          if (settingsChanged) {
            if (newAppSettings) handleSettingsChange(newAppSettings);
          }

          await refreshAllFolderTrees();
        } catch (err) {
          toast.error(`Failed to rename folder: ${err}`);
        }
      }
    },
    [refreshAllFolderTrees, refreshImageList],
  );

  const applyRenameOutcome = useCallback(
    async (outcome: RenameOutcome) => {
      if (outcome.images.length === 0) return;
      forgetLibraryChanges();
      const mapPath = pathMapper(outcome);
      const { libraryActivePath, multiSelectedPaths, setLibrary } = useLibraryStore.getState();
      const movedImages = new Set(outcome.images.map((change) => change.from));

      useProcessStore.getState().setProcess((state) => {
        const thumbnails = { ...state.thumbnails };
        const mediumThumbnails = { ...state.mediumThumbnails };
        movedImages.forEach((path) => {
          delete thumbnails[path];
          delete mediumThumbnails[path];
        });
        return { thumbnails, mediumThumbnails };
      });

      await refreshAlbumTree();
      await refreshImageList();

      setLibrary({
        libraryActivePath: libraryActivePath ? mapPath(libraryActivePath) : null,
        multiSelectedPaths: multiSelectedPaths.map(mapPath),
      });
      const { selectedImage } = useEditorStore.getState();
      if (selectedImage && movedImages.has(selectedImage.path)) {
        // Renaming from the library must not open the editor.
        await handleImageSelect(mapPath(selectedImage.path), useUIStore.getState().activeView === 'editor');
      }
      globalImageCache.deleteWhere((path) => movedImages.has(path));
    },
    [refreshImageList, handleImageSelect],
  );

  const handleUndoRename = useCallback(async () => {
    if (!guardOfflineCommand(Invokes.UndoLastRename)) return;
    let releaseSaves: Awaited<ReturnType<typeof holdEditorSaves>> | undefined;
    let follow = (path: string) => path;
    try {
      releaseSaves = await holdEditorSaves(photoEditorImage());
      await libraryMetadataWritesSaved();
      const outcome: RenameOutcome = await invoke(Invokes.UndoLastRename);
      follow = pathMapper(outcome);
      await applyRenameOutcome(outcome);
      toast.success(i18n.t('modals.renameFile.undone'));
    } catch (err) {
      toast.error(i18n.t('modals.renameFile.undoFailed', { err }));
    } finally {
      releaseSaves?.(follow);
    }
  }, [applyRenameOutcome]);

  const handleSaveRename = useCallback(
    async (nameTemplate: string, options: RenameOptions) => {
      if (!guardOfflineCommand(Invokes.RenameFiles)) return;
      const { renameTargetPaths, setUI } = useUIStore.getState();

      if (renameTargetPaths.length > 0 && nameTemplate) {
        let releaseSaves: Awaited<ReturnType<typeof holdEditorSaves>> | undefined;
        let follow = (path: string) => path;
        try {
          releaseSaves = await holdEditorSaves(photoEditorImage(), renameTargetPaths);
          let renamed: RenameOutcome | undefined;
          await followProjectRename(renameTargetPaths, async () => {
            const outcome = await invoke<RenameOutcome>(Invokes.RenameFiles, {
              nameTemplate,
              options,
              paths: renameTargetPaths,
            });
            renamed = outcome;
            const byFrom = new Map(outcome.files.map((file) => [file.from, file.to]));
            return renameTargetPaths.map((path) => byFrom.get(path) ?? path);
          });
          if (!renamed) throw new Error('Rename produced no outcome');
          const outcome = renamed;
          follow = pathMapper(outcome);
          await applyRenameOutcome(outcome);
          toast.success(({ closeToast }) =>
            createElement(UndoToast, {
              closeToast,
              message: i18n.t('modals.renameFile.renamed', { count: outcome.files.length }),
              onUndo: handleUndoRename,
              undoLabel: i18n.t('modals.renameFile.undo'),
            }),
          );
        } catch (err) {
          toast.error(`Failed to rename files: ${err}`);
        } finally {
          releaseSaves?.(follow);
        }
      }
      setUI({ renameTargetPaths: [] });
    },
    [applyRenameOutcome, handleUndoRename],
  );

  const handleRenameFiles = useCallback((paths: Array<string>) => {
    if (!guardOfflineCommand(Invokes.RenameFiles)) return;
    if (paths && paths.length > 0) {
      useUIStore.getState().setUI({ renameTargetPaths: paths, isRenameFileModalOpen: true });
    }
  }, []);

  const startImportFiles = useCallback(
    async (sourcePaths: string[], destinationFolder: string, settings: ImportSettings) => {
      if (!guardOfflineCommand(Invokes.ImportFiles)) return;
      if (sourcePaths.length === 0 || !destinationFolder) return;

      useProcessStore.getState().setImportState({ destination: destinationFolder });
      try {
        await invoke(Invokes.ImportFiles, { destinationFolder, settings, sourcePaths });
      } catch (err) {
        console.error('Failed to start import:', err);
        useProcessStore
          .getState()
          .setImportState({ status: Status.Error, errorMessage: `Failed to start import: ${err}` });
      }
    },
    [],
  );

  const handleStartImport = useCallback(
    async (settings: ImportSettings) => {
      const { importTargetFolder, importSourcePaths } = useUIStore.getState();
      if (!importTargetFolder) return;
      await startImportFiles(importSourcePaths, importTargetFolder, settings);
    },
    [startImportFiles],
  );

  const handleImportClick = useCallback(
    async (targetPath: string) => {
      if (!guardOfflineCommand(Invokes.ImportFiles)) return;
      const { supportedTypes, osPlatform } = useSettingsStore.getState();
      const { setUI } = useUIStore.getState();
      const isAndroid = osPlatform === 'android';

      try {
        const nonRaw = supportedTypes?.nonRaw || [];
        const raw = supportedTypes?.raw || [];
        const video = isAndroid ? [] : supportedTypes?.video || [];

        const expandExtensions = (exts: string[]) => {
          return Array.from(new Set(exts.flatMap((ext) => [ext.toLowerCase(), ext.toUpperCase()])));
        };

        const processedNonRaw = expandExtensions(nonRaw);
        const processedRaw = expandExtensions(raw);
        const processedVideo = expandExtensions(video);
        const allImageExtensions = [...processedNonRaw, ...processedRaw];
        const allExtensions = [...allImageExtensions, ...processedVideo];

        const typeFilters = isAndroid
          ? []
          : [
              { name: 'All Supported Files', extensions: allExtensions },
              { name: 'All Supported Images', extensions: allImageExtensions },
              { name: 'RAW Images', extensions: processedRaw },
              { name: 'Standard Images (JPEG, PNG, etc.)', extensions: processedNonRaw },
              { name: 'Videos', extensions: processedVideo },
              { name: 'All Files', extensions: ['*'] },
            ];

        const selected = await open({
          filters: typeFilters,
          multiple: true,
          title: 'Select files to import',
        });

        if (Array.isArray(selected) && selected.length > 0) {
          const invalidExtensions = new Set<string>();
          const allowedExtensions = new Set(allExtensions.map((e) => e.toLowerCase()));

          const resolvedFiles = await Promise.all(
            selected.map(async (path) => {
              if (isAndroid) {
                try {
                  return await invoke<string>('resolve_android_content_uri_name', { uriStr: path });
                } catch (e) {
                  console.error('Failed to resolve URI:', e);
                  return path;
                }
              }
              return path;
            }),
          );

          const validFiles = selected.filter((originalPath, index) => {
            const resolvedName = resolvedFiles[index];
            const ext = resolvedName.split('.').pop()?.toLowerCase() || 'unknown';

            if (!allowedExtensions.has(ext)) {
              invalidExtensions.add(`.${ext}`);
              return false;
            }
            return true;
          });

          if (invalidExtensions.size > 0) {
            const extList = Array.from(invalidExtensions).join(', ');
            if (validFiles.length === 0) {
              toast.error(`Unsupported file format(s) detected: ${extList}`);
              return;
            }
            toast.warning(`Skipped unsupported file format(s): ${extList}`);
          }

          if (isAndroid) {
            const DEFAULT_IMPORT_SETTINGS = {
              filenameTemplate: '{original_filename}',
              organizeByDate: false,
              dateFolderFormat: 'YYYY/MM-DD',
              deleteAfterImport: false,
            };
            await startImportFiles(validFiles, targetPath, DEFAULT_IMPORT_SETTINGS);
            return;
          }

          setUI({ importSourcePaths: validFiles, importTargetFolder: targetPath, isImportModalOpen: true });
        }
      } catch (err) {
        console.error('Failed to open file dialog for import:', err);
      }
    },
    [startImportFiles],
  );

  const handlePasteFiles = useCallback(async (mode = 'copy') => {
    const { currentFolderPath } = useLibraryStore.getState();
    if (currentFolderPath) await pasteFiles(mode === 'copy' ? JobKind.Copy : JobKind.Move, currentFolderPath);
  }, []);

  return {
    requestDeletePaths,
    executeDelete,
    handleDeleteSelected,
    handleDeleteRejected,
    handleCreateFolder,
    handleRenameFolder,
    handleSaveRename,
    handleUndoRename,
    handleRenameFiles,
    handleStartImport,
    startImportFiles,
    handleImportClick,
    handlePasteFiles,
  };
}
