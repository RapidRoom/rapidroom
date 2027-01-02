import { loadAlbumTree } from '../utils/albums';
import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { exit } from '@tauri-apps/plugin-process';
import i18n from 'i18next';
import { toast } from 'react-toastify';

import { useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { confirmProjectLeave, isProjectPath } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { Album } from '../types/library';
import { filterToAlbumId, getImmichAlbumImages } from '../utils/immichApi';
import { errorReason } from '../utils/errors';
import { DEFAULT_HDR_HEADROOM, ExportColorSpace, ExportSettings, Status } from '../types/export';
import { debouncedSave } from './useEditorActions';
import { CARD_OPENED_ALBUM_ID, isPathInCardRoot } from '../utils/cardMode';

export function useExternalEditSession(
  handleImageSelect: (path: string) => void,
  handleOpenContainingFolder: (path: string) => Promise<void>,
  handleSelectAlbum: (
    albumId: string,
    albumName: string,
    imagePaths: Array<string>,
    preserveEditor: boolean,
    skipHistory?: boolean,
    readOnly?: boolean,
    expectedCardRoot?: string | null,
  ) => Promise<boolean | undefined>,
  externalOpenGenerationRef: RefObject<number>,
) {
  const filesToOpen = useProcessStore((state) => state.filesToOpen);
  const externalEditSession = useProcessStore((state) => state.externalEditSession);
  const exportStatus = useProcessStore((state) => state.exportState.status);
  const [isFinishing, setIsFinishing] = useState(false);

  const handleImageSelectRef = useRef(handleImageSelect);
  const handleOpenContainingFolderRef = useRef(handleOpenContainingFolder);
  const handleSelectAlbumRef = useRef(handleSelectAlbum);
  useEffect(() => {
    handleImageSelectRef.current = handleImageSelect;
    handleOpenContainingFolderRef.current = handleOpenContainingFolder;
    handleSelectAlbumRef.current = handleSelectAlbum;
  });

  useEffect(() => {
    if (!filesToOpen) return;
    useProcessStore.getState().setProcess({ filesToOpen: null });
    const { paths, skipped, immichAsset } = filesToOpen;
    if (skipped > 0) toast.warning(i18n.t('library.opened.skipped', { count: skipped }));
    const openImmichAsset = async (assetId: string) => {
      const albumId = filterToAlbumId({ assetId });
      const image = (await getImmichAlbumImages(albumId)).find((image) => !image.is_virtual_copy);
      if (!image) {
        toast.warning(i18n.t('library.opened.skipped', { count: 1 }));
        return;
      }
      if (!(await confirmProjectLeave())) return;
      // Showing the album takes an offline folder off the screen, which would refuse the photo.
      const album = handleSelectAlbumRef.current(albumId, i18n.t('library.opened.title'), [], true);
      handleImageSelectRef.current(image.path);
      await album;
    };
    if (immichAsset) {
      openImmichAsset(immichAsset).catch((error) =>
        toast.error(i18n.t('immich.toasts.downloadFailed', { error: errorReason(error) })),
      );
      return;
    }
    if (paths.length === 0) return;
    const open = async () => {
      const generation = ++externalOpenGenerationRef.current;
      const cardRoot = useLibraryStore.getState().cardBrowseRoot;
      const current = () =>
        generation === externalOpenGenerationRef.current && useLibraryStore.getState().cardBrowseRoot === cardRoot;
      if (cardRoot && paths.some((path) => !isPathInCardRoot(path, cardRoot))) {
        throw new Error('Leave read-only card browsing before opening a photo outside the card.');
      }
      if (!isProjectPath(paths[0]) && !(await confirmProjectLeave())) return;
      if (!current()) return;
      if (paths.length === 1) {
        await handleOpenContainingFolderRef.current(paths[0]);
        return;
      }

      let album: Album;
      if (cardRoot) {
        album = { type: 'album', id: CARD_OPENED_ALBUM_ID, name: i18n.t('library.opened.title'), images: paths };
      } else {
        album = await invoke<Album>(Invokes.SetOpenedAlbum, { name: i18n.t('library.opened.title'), paths });
        if (!current() || album.images.length === 0) return;
        await loadAlbumTree();
      }

      if (album.images.length === 0 || !current()) return;
      handleImageSelectRef.current(album.images[0]);
      await handleSelectAlbumRef.current(album.id, album.name, album.images, true, !!cardRoot, !!cardRoot, cardRoot);
    };
    open().catch((error) => {
      console.error('Failed to open files:', error);
      toast.error('Could not load the opened photo folder.');
    });
  }, [filesToOpen]);

  useEffect(() => {
    if (!externalEditSession) return;
    setIsFinishing(false);
    handleImageSelectRef.current(externalEditSession.source);
  }, [externalEditSession]);

  useEffect(() => {
    if (!isFinishing) return;
    if (exportStatus === Status.Success) {
      exit(0);
    } else if (exportStatus === Status.Error || exportStatus === Status.Cancelled) {
      setIsFinishing(false);
    }
  }, [isFinishing, exportStatus]);

  const finishExternalEdit = useCallback(async () => {
    const session = useProcessStore.getState().externalEditSession;
    const { selectedImage, adjustments } = useEditorStore.getState();
    if (!session || !selectedImage) return;

    debouncedSave.flush();

    const exportSettings: ExportSettings = {
      filenameTemplate: null,
      jpegQuality: session.jpegQuality,
      tiffBitDepth: 16,
      jxlBitDepth: 8,
      colorSpace: ExportColorSpace.Srgb,
      hdr: false,
      hdrHeadroom: DEFAULT_HDR_HEADROOM,
      keepMetadata: true,
      preserveTimestamps: false,
      preserveFolders: false,
      destinationType: 'customFolder',
      subfolder: '',
      resize: null,
      border: null,
      pad: null,
      stripGps: false,
      stripPrivateMetadata: false,
      exportMasks: false,
      watermark: null,
    };

    setIsFinishing(true);
    useProcessStore.getState().setExportState({
      destination: session.output,
      status: Status.Exporting,
      progress: { current: 0, total: 1 },
      errorMessage: '',
      exportedCount: undefined,
      skippedCount: undefined,
    });

    try {
      await invoke(Invokes.ExportImages, {
        paths: [session.source],
        outputFolderOrFile: session.output,
        isExplicitFilePath: true,
        baseOriginFolders: [],
        exportSettings,
        outputFormat: session.format,
        currentEditPath: selectedImage.path,
        currentEditAdjustments: adjustments || null,
      });
    } catch (error) {
      setIsFinishing(false);
      const message = typeof error === 'string' ? error : 'Export failed';
      useProcessStore.getState().setExportState({
        status: Status.Error,
        errorMessage: message.includes('immich:') ? errorReason(message) : message,
      });
    }
  }, []);

  return { externalEditSession, isFinishing, finishExternalEdit };
}
