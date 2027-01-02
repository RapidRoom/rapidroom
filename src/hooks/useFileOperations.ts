import { refreshAlbumTree } from '../utils/albums';
import { isImmichAlbumId } from '../utils/immichApi';
import { useCallback, useRef } from 'react';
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
  photoEditorImage,
} from '../store/videoIntegration';
import type { MoveOutcome } from '../store/useVideoStore';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { ImageFlag, type ImageFile } from '../types/library';
import { Invokes } from '../types/invokes';
import { Status } from '../types/export';
import type { RenameOptions } from '../utils/batchRename';
import { trashOrAskPermanent, type DeleteOutcome } from '../utils/permanentDelete';
import { errorText } from '../utils/errors';
import { planDeleteChoices, type DeleteChoice } from '../utils/deleteChoices';
import { deleteQuestion, findImmichPhotos, immichTrashNotes } from '../utils/rapidroom/deleteQuestion';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { notePhotoDelete } from '../utils/libraryUndo';
import { askedAt, chosenSince, guardPendingValues, holdRatings, unreadPaths } from '../utils/rapidroom/pendingValues';
import { noteGonePhotos, trackPhotoMove } from '../utils/filterExitUndo';
import { failedPhotoPath } from '../utils/rapidroom/failedPhoto';
import { pasteFiles } from '../utils/rapidroom/pasteFiles';
import { coversPhotos, holdEditorSaves } from '../utils/editorAutosave';
import { RENAMED } from '../utils/photoWriteQueue';
import { globalImageCache } from '../utils/ImageLRUCache';
import { moveWithEdits } from '../utils/rapidroom/moveWithEdits';
import { expandShownGroups } from '../utils/groupingMode';
import { holdComparison } from '../utils/rapidroom/framedDelete';
import { cullingTarget, shownCullingPanes } from './useLibraryActions';
import { computeCurrentSortedLibrary } from './useSortedLibrary';
import { renamePhotos, undoLastRename } from '../utils/rapidroom/renameSteps';
import { renameFolder, takeFromAlbum } from '../utils/libraryOps';
import { noteFailedTransfer } from '../utils/rapidroom/unfinishedFiles';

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
  const now = chosenSince();
  return useProcessStore
    .getState()
    .runJob(kind, { progress: { total: sourcePaths.length }, detail: destinationFolder }, () =>
      kind === JobKind.Copy
        ? followProjectCopy(sourcePaths, () => invoke(Invokes.CopyFiles, { sourcePaths, destinationFolder })).then(
            (summary) => {
              if ((summary as { failed?: number } | undefined)?.failed) noteFailedTransfer();
              return summary;
            },
          )
        : // From the start: it can first wait for stars that are being saved, or for another move.
          holdRatings(
            trackPhotoMove(
              followProjectMove(sourcePaths, async () => {
                // It can have waited for another move, and a rename has ended meanwhile.
                if (now(sourcePaths).some((path, index) => path !== sourcePaths[index])) throw new Error(RENAMED);
                return moveWithEdits(
                  sourcePaths,
                  () => invoke<MoveOutcome>(Invokes.MoveFiles, { sourcePaths, destinationFolder }),
                  ({ moved }) => moved,
                );
              }),
            ),
            coversPhotos(sourcePaths),
          ).then(async (res) => {
            onMoved?.(res);
            await refreshAlbumTree();
            if (res.error) throw res.error;
            return res.moved;
          }),
    );
};

/** For a dialog or menu that can stay open during a rename: the names by then, or none if a photo can't be told. */
export const chosenForDelete = () => {
  const now = chosenSince();
  return (paths: string[]) => {
    try {
      return now(paths);
    } catch (err) {
      toast.error(`Failed to delete files: ${errorText(err)}`);
      return [];
    }
  };
};

// A hung mount can block the check; the dialog only loses its network note then.
interface DeleteOptions {
  includeAssociated: boolean;
  /** A choice from the delete dialog, with exactly the files it listed. */
  choice?: DeleteChoice;
  expectedFiles?: Array<string>;
  /** The files of the photo with the frame in Culling: the rest of the selection stays (#1371). */
  isFramed?: boolean;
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
const isDeletedFrom = (deletedPaths: Set<string>, path: string) =>
  deletedPaths.has(path) || deletedPaths.has(path.split('?vc=')[0]);

const withoutExtension = (path: string) => path.replace(/\.[^./\\]*$/, '');

export function useFileOperations(
  refreshImageList: () => Promise<void>,
  refreshAllFolderTrees: () => Promise<void>,
  handleImageSelect: (path: string, openInEditor?: boolean) => void | Promise<void>,
  handleBackToLibrary: () => void | Promise<void>,
  sortedImageList: ImageFile[],
) {
  const { t } = useTranslation();

  const executeDelete = useCallback(
    async (pathsToDelete: Array<string>, options: DeleteOptions = { includeAssociated: false }) => {
      if (!guardOfflineCommand('delete_files_from_disk')) return;
      if (!pathsToDelete || pathsToDelete.length === 0) return;

      const at = askedAt();
      const { libraryActivePath, imageList, setLibrary } = useLibraryStore.getState();
      const listed = imageList.map((image) => image.path);
      const selectedImage = photoEditorImage();
      const { activeView } = useUIStore.getState(); // <-- Check active view

      // Determine the active path based on the current view
      const editorPath = activeView === 'editor' ? (selectedImage?.path ?? failedPhotoPath()) : null;
      const activePath = editorPath ?? libraryActivePath;

      // A delete choice (#748) trashes the files its dialog listed, which can keep the selected
      // photo (RAW only, derivatives only) and take others.
      const removedPaths = options.choice ? (options.expectedFiles ?? []) : pathsToDelete;

      const keepComparison = options.isFramed ? holdComparison(pathsToDelete) : undefined;

      let goneFor = new Set<string>();
      let releaseSaves: Awaited<ReturnType<typeof holdEditorSaves>> | undefined;
      const selectAfterDelete = async (deletedPaths: Array<string>) => {
        if (deletedPaths.length === 0) return;
        let nextImagePath: string | null = null;
        const isDeleted = (path: string) => isDeletedFrom(goneFor, path) && !releaseSaves?.isReused(path);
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

        if (editorPath) {
          const physicalPath = editorPath.split('?vc=')[0];
          const isFileBeingEditedDeleted = deletedPaths.some((p) => p === editorPath || p === physicalPath);

          if (isFileBeingEditedDeleted) {
            if (nextImagePath) {
              await handleImageSelect(nextImagePath);
            } else {
              await handleBackToLibrary();
            }
          } else {
            // Clicked while it was being deleted.
            const open = photoEditorImage();
            if (open && isDeleted(open.path)) await handleBackToLibrary();
          }
        } else {
          if (keepComparison?.(isDeleted)) {
            // The others stay selected.
          } else if (nextImagePath) {
            setLibrary({ multiSelectedPaths: [nextImagePath], libraryActivePath: nextImagePath });
          } else {
            setLibrary({ multiSelectedPaths: [], libraryActivePath: null });
          }

          // The user can have opened another photo meanwhile.
          const open = photoEditorImage();
          if (open && isDeleted(open.path)) useEditorStore.getState().setEditor({ selectedImage: null });
        }
      };

      try {
        releaseSaves = await holdEditorSaves(selectedImage, removedPaths);
        const command = options.includeAssociated ? 'delete_files_with_associated' : 'delete_files_from_disk';
        let kept: Array<string> = [];
        let keptCount = 0;
        const deletedPaths = () => {
          const left = new Set(kept);
          return removedPaths.filter((path) => !left.has(path));
        };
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
        const gone = [...deletedPaths(), ...siblings];
        goneFor = new Set(gone);
        noteGonePhotos(gone.filter((path) => !releaseSaves?.isReused(path)));
        if (gone.length > 0) notePhotoDelete(at);
        await refreshAlbumTree();
        await refreshImageList();
        if (keptCount > 0) toast.info(t('permanentDelete.kept', { count: keptCount }));
        const isOpenPhotoKept = !editorPath || !isDeletedFrom(goneFor, editorPath);
        // The list still shows the associated files when a newer refresh took over from the one above.
        await selectAfterDelete(gone);
        if (kept.length > 0 && isOpenPhotoKept && !options.isFramed) {
          // The user kept some photos the trash refused; leave the selection on them.
          setLibrary({ multiSelectedPaths: kept, libraryActivePath: kept[0] });
        }
      } catch (err) {
        console.error('Failed to delete files:', err);
        toast.error(`Failed to delete files: ${errorText(err)}`);
      } finally {
        // Another photo can get the name.
        globalImageCache.deleteWhere((path) => isDeletedFrom(goneFor, path));
        releaseSaves?.((path) => (isDeletedFrom(goneFor, path) ? null : path));
      }
    },
    [refreshImageList, handleBackToLibrary, sortedImageList, handleImageSelect, t],
  );

  const lastFramedRequest = useRef(0);

  const requestDeletePaths = useCallback(
    async (paths: string[], assistantRequest = false, isFramed = false) => {
      if (!guardOfflineCommand('delete_files_from_disk')) return;
      // The frame can move on while the questions are prepared. Only the last one is asked.
      const request = isFramed ? ++lastFramedRequest.current : 0;
      const isOutdated = () => isFramed && request !== lastFramedRequest.current;
      const { imageList } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();

      const pathsToDelete = [...paths];
      // The dialog can stay open while a rename gives these names to other photos.
      const now = chosenForDelete();
      if (pathsToDelete.length === 0) {
        return;
      }

      const isSingle = pathsToDelete.length === 1;

      const hasCopies = (path: string) => imageList.some((image) => image.path.startsWith(`${path}?vc=`));
      const selectionHasVirtualCopies =
        (isSingle || isFramed) &&
        !pathsToDelete[0].includes('?vc=') &&
        (assistantRequest || pathsToDelete.some(hasCopies));

      const modalMessage = await deleteQuestion(pathsToDelete, selectionHasVirtualCopies, t, isFramed);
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
        toast.error(`Failed to delete files: ${errorText(err)}`);
        return;
      }
      if (isOutdated()) return;
      if (choices) {
        setUI({
          deleteChoicesModalState: {
            choices,
            isOpen: true,
            isPair: isFramed && !isSingle,
            note: networkNote.trim() || undefined,
            onConfirm: (choice, expectedFiles) =>
              executeDelete(now(pathsToDelete), {
                includeAssociated: false,
                isFramed,
                choice,
                expectedFiles: now(expectedFiles),
              }),
          },
        });
        return;
      }

      setUI({
        confirmModalState: {
          confirmText: t('library.delete.confirm'),
          confirmVariant: 'destructive',
          defaultToSecondary: Boolean(albumId),
          isOpen: true,
          message:
            (assistantRequest
              ? `${modalMessage}\n\nRequested item: ${pathsToDelete.map((path) => path.split(/[\\/]/).at(-1)).join(', ')}`
              : modalMessage) +
            networkNote +
            albumNote,
          onConfirm: () => executeDelete(now(pathsToDelete), { includeAssociated: false, isFramed }),
          onSecondary: albumId
            ? () => {
                const files = now(pathsToDelete);
                const keepComparison = isFramed ? holdComparison(files) : undefined;
                void takeFromAlbum(albumId, files).then(() => keepComparison?.(() => false));
              }
            : undefined,
          secondaryText: albumId ? t('library.delete.removeFromAlbum') : undefined,
          title: t('library.delete.title'),
        },
      });
    },
    [executeDelete, t],
  );

  const handleDeleteSelected = useCallback(async () => {
    const { imageList, multiSelectedPaths, setLibrary } = useLibraryStore.getState();
    if (!shownCullingPanes()) return requestDeletePaths(multiSelectedPaths);
    // In Culling it takes the photo with the frame, like the keys for stars, flags and labels (#1371).
    const target = cullingTarget();
    if (!target) return;
    setLibrary({ libraryActivePath: target.active });
    await requestDeletePaths(expandShownGroups(imageList, [target.active]), false, true);
  }, [requestDeletePaths]);

  const handleDeleteRejected = useCallback(async () => {
    if (!guardOfflineCommand('delete_files_from_disk') || !guardPendingValues()) return;
    const { imageList } = useLibraryStore.getState();
    const now = chosenForDelete();
    const fileOf = (path: string) => path.split('?vc=')[0];
    // Somebody else can have taken the flag away since. A file goes with all its virtual copies.
    const unread = new Set([...unreadPaths()].map(fileOf));
    const rejectedPaths = imageList
      .filter((image) => image.flag === ImageFlag.Reject && !unread.has(fileOf(image.path)))
      .map((image) => image.path);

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
      immichTrashNotes(rejectedPaths, await findImmichPhotos(rejectedPaths), t)
        .map((note) => `\n\n${note}`)
        .join('') +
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
        onConfirm: () => executeDelete(now(rejectedPaths), { includeAssociated: false }),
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
          toast.error(`Failed to create folder: ${errorText(err)}`);
        }
      }
    },
    [refreshAllFolderTrees],
  );

  const handleRenameFolder = useCallback(async (newName: string) => {
    if (!guardOfflineCommand(Invokes.RenameFolder)) return;
    const { folderActionTarget } = useUIStore.getState();
    if (newName?.trim() && folderActionTarget) await renameFolder(folderActionTarget, newName.trim());
  }, []);

  const handleUndoRename = useCallback(async () => {
    if (guardOfflineCommand(Invokes.UndoLastRename)) await undoLastRename();
  }, []);

  const handleSaveRename = useCallback(async (nameTemplate: string, options: RenameOptions) => {
    if (!guardOfflineCommand(Invokes.RenameFiles)) return;
    const { renameTargetPaths, setUI } = useUIStore.getState();
    // First: while this rename runs, the dialog can be opened for other photos.
    setUI({ renameTargetPaths: [] });
    if (renameTargetPaths.length > 0 && nameTemplate) await renamePhotos(renameTargetPaths, nameTemplate, options);
  }, []);

  const handleRenameFiles = useCallback((paths: Array<string>) => {
    if (!guardOfflineCommand(Invokes.RenameFiles)) return;
    if (paths && paths.length > 0) {
      useUIStore.getState().setUI({ renameTargetPaths: paths, isRenameFileModalOpen: true });
    }
  }, []);

  const startImportFiles = useCallback(
    async (sourcePaths: string[], destinationFolder: string, settings: ImportSettings, ejectCard = false) => {
      if (!guardOfflineCommand(Invokes.ImportFiles)) return;
      if (sourcePaths.length === 0 || !destinationFolder) return;

      useProcessStore.getState().setImportState({ destination: destinationFolder, stays: undefined });
      try {
        await invoke(Invokes.ImportFiles, { destinationFolder, settings, sourcePaths, ejectCard });
      } catch (err) {
        console.error('Failed to start import:', err);
        useProcessStore
          .getState()
          .setImportState({ status: Status.Error, errorMessage: `Failed to start import: ${errorText(err)}` });
      }
    },
    [],
  );

  const handleStartImport = useCallback(
    async (settings: ImportSettings, ejectCard?: boolean) => {
      const { importTargetFolder, importSourcePaths } = useUIStore.getState();
      if (!importTargetFolder) return;
      await startImportFiles(importSourcePaths, importTargetFolder, settings, ejectCard);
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
