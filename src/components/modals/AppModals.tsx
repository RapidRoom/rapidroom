import type { ImageFlag } from '../../types/library';
import { useShallow } from 'zustand/react/shallow';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { closeMergeModal, useUIStore } from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { selectAiModelDownloadStatus, useProcessStore } from '../../store/useProcessStore';
import { useEditorStore } from '../../store/useEditorStore';
import CopyPasteSettingsModal from './CopyPasteSettingsModal';
import MergeModal from './MergeModal';
import DenoiseModal from './DenoiseModal';
import type { DenoiseMethod } from './DenoiseModal';
import CreateFolderModal from './CreateFolderModal';
import RenameFolderModal from './RenameFolderModal';
import RenameFileModal from './RenameFileModal';
import { RenameOptions } from '../../utils/batchRename';
import ConfirmModal from './ConfirmModal';
import DeleteChoicesModal from './DeleteChoicesModal';
import ImportSettingsModal from './ImportSettingsModal';
import CardImportModal from './CardImportModal';
import { MatchLookPicker } from '../rapidroom/MatchLook';
import CullingModal from './CullingModal';
import DuplicatesModal from './DuplicatesModal';
import MergeBracketsModal from '../rapidroom/MergeBracketsModal';
import { markExtrasRejected } from '../../utils/duplicateMarking';
import CollageModal from './CollageModal';
import OrganizeModals from './OrganizeModals';
import { ProjectSwitcher, TimelapseModal } from '../../store/videoIntegration';
import LightroomImportModal from './LightroomImportModal';
import { AppSettings } from '../../types/settings';
import { AlbumItem, AlbumGroup, MergeSettings } from '../../types/library';
import { CopyPasteSettings } from '../../utils/adjustments';

export interface AppModalsProps {
  handleImageSelect: (path: string) => void;
  handleMergeSettingsChange: (settings: MergeSettings) => Promise<void>;
  handleCancelMergeSave: () => void;
  handleSaveMerge: () => Promise<string | null>;
  handleStartMerge: () => void;
  handleApplyDenoise: (
    intensity: number,
    method: DenoiseMethod,
    sharpen?: boolean,
    allowModelDownload?: boolean,
  ) => Promise<void>;
  handleBatchDenoise: (
    intensity: number,
    method: DenoiseMethod,
    paths: string[],
    sharpen?: boolean,
    allowModelDownload?: boolean,
  ) => Promise<string[]>;
  handleSaveDenoisedImage: () => Promise<string>;
  handleCreateFolder: (folderName: string) => Promise<void>;
  handleRenameFolder: (newName: string) => Promise<void>;
  handleSaveRename: (nameTemplate: string, options: RenameOptions) => Promise<void>;
  handleUndoRename: () => Promise<void>;
  handleStartImport: (settings: any, ejectCard?: boolean) => Promise<void>;
  handleSetFlag: (flag: ImageFlag | null, paths?: string[], options?: { exact?: boolean }) => void;
  handleRate: (rating: number, paths?: string[], toggle?: boolean) => void;
  executeDelete: (paths: string[], options?: { includeAssociated: boolean }) => Promise<void>;
  handleSaveCollage: (base64Data: string, firstPath: string) => Promise<string>;
  handleCreateAlbumItem: (name: string, type: 'album' | 'group') => Promise<void>;
  handleRenameAlbumItem: (newName: string) => Promise<void>;
  refreshAllFolderTrees: () => Promise<void>;
  refreshImageList: () => Promise<void>;
}

export default function AppModals(props: AppModalsProps) {
  const { t } = useTranslation();
  const { appSettings, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const {
    isCreateFolderModalOpen,
    isRenameFolderModalOpen,
    isRenameFileModalOpen,
    isImportModalOpen,
    isCopyPasteSettingsModalOpen,
    folderActionTarget,
    renameTargetPaths,
    importSourcePaths,
    isCreateAlbumModalOpen,
    isCreateAlbumGroupModalOpen,
    isRenameAlbumModalOpen,
    albumActionTarget,
    lightroomImportCatalog,
    confirmModalState,
    deleteChoicesModalState,
    mergeModalState,
    denoiseModalState,
    closeDenoiseModal,
    cullingModalState,
    duplicatesModalState,
    collageModalState,
    setUI,
  } = useUIStore(
    useShallow((state) => ({
      isCreateFolderModalOpen: state.isCreateFolderModalOpen,
      isRenameFolderModalOpen: state.isRenameFolderModalOpen,
      isRenameFileModalOpen: state.isRenameFileModalOpen,
      isImportModalOpen: state.isImportModalOpen,
      isCopyPasteSettingsModalOpen: state.isCopyPasteSettingsModalOpen,
      folderActionTarget: state.folderActionTarget,
      renameTargetPaths: state.renameTargetPaths,
      importSourcePaths: state.importSourcePaths,
      isCreateAlbumModalOpen: state.isCreateAlbumModalOpen,
      isCreateAlbumGroupModalOpen: state.isCreateAlbumGroupModalOpen,
      isRenameAlbumModalOpen: state.isRenameAlbumModalOpen,
      albumActionTarget: state.albumActionTarget,
      lightroomImportCatalog: state.lightroomImportCatalog,
      confirmModalState: state.confirmModalState,
      deleteChoicesModalState: state.deleteChoicesModalState,
      mergeModalState: state.mergeModalState,
      denoiseModalState: state.denoiseModalState,
      closeDenoiseModal: state.closeDenoiseModal,
      cullingModalState: state.cullingModalState,
      duplicatesModalState: state.duplicatesModalState,
      collageModalState: state.collageModalState,
      setUI: state.setUI,
    })),
  );

  const mergeSourcePaths = mergeModalState.sourcePaths;
  const mergeLoadingPath =
    mergeSourcePaths.length > 0 ? mergeSourcePaths[Math.floor(mergeSourcePaths.length / 2)] : null;
  const mergeThumbnail = useProcessStore((state) =>
    mergeLoadingPath ? state.thumbnails[mergeLoadingPath] : undefined,
  );
  const denoiseLoadingPath = denoiseModalState.targetPaths.length > 0 ? denoiseModalState.targetPaths[0] : null;
  const denoiseThumbnail = useProcessStore((state) =>
    denoiseLoadingPath ? state.thumbnails[denoiseLoadingPath] : undefined,
  );
  const aiModelDownloadStatus = useProcessStore(selectAiModelDownloadStatus);
  const { selectedImage, finalPreviewUrl } = useEditorStore(
    useShallow((state) => ({
      selectedImage: state.selectedImage,
      finalPreviewUrl: state.finalPreviewUrl,
    })),
  );

  const closeConfirmModal = () => {
    setUI((state) => ({ confirmModalState: { ...state.confirmModalState, isOpen: false } }));
  };

  const currentAlbumData = (() => {
    if (!albumActionTarget) return null;
    const { albumTree } = useLibraryStore.getState();
    const findNode = (nodes: AlbumItem[]): AlbumItem | null => {
      for (const n of nodes) {
        if (n.id === albumActionTarget) return n;
        if (n.type === 'group') {
          const res = findNode((n as AlbumGroup).children);
          if (res) return res;
        }
      }
      return null;
    };
    return findNode(albumTree);
  })();

  const currentAlbumName = currentAlbumData?.name || '';
  const isAlbumGroup = currentAlbumData?.type === 'group';

  return (
    <>
      <CopyPasteSettingsModal
        isOpen={isCopyPasteSettingsModalOpen}
        onClose={() => setUI({ isCopyPasteSettingsModalOpen: false })}
        settings={appSettings?.copyPasteSettings as CopyPasteSettings}
        onSave={(newSettings) =>
          handleSettingsChange({ ...appSettings, copyPasteSettings: newSettings } as AppSettings)
        }
      />
      <MergeModal
        loadingImageUrl={mergeThumbnail || null}
        onCancelSave={props.handleCancelMergeSave}
        onClose={closeMergeModal}
        onOpenFile={(path: string) => props.handleImageSelect(path)}
        onSave={props.handleSaveMerge}
        onSettingsChange={props.handleMergeSettingsChange}
        onStart={props.handleStartMerge}
        state={mergeModalState}
      />
      <DenoiseModal
        isOpen={denoiseModalState.isOpen}
        onClose={closeDenoiseModal}
        onDenoise={props.handleApplyDenoise}
        onBatchDenoise={props.handleBatchDenoise}
        onSave={props.handleSaveDenoisedImage}
        onOpenFile={props.handleImageSelect}
        previewBase64={denoiseModalState.previewBase64}
        originalBase64={denoiseModalState.originalBase64 || null}
        isProcessing={denoiseModalState.isProcessing}
        jobId={denoiseModalState.jobId}
        error={denoiseModalState.error}
        progressMessage={denoiseModalState.progressMessage}
        aiModelDownloadStatus={aiModelDownloadStatus}
        isRaw={denoiseModalState.isRaw}
        targetPaths={denoiseModalState.targetPaths}
        loadingImageUrl={
          denoiseModalState.targetPaths.length > 0
            ? denoiseThumbnail || (selectedImage?.path === denoiseModalState.targetPaths[0] ? finalPreviewUrl : null)
            : null
        }
      />
      <CreateFolderModal
        isOpen={isCreateFolderModalOpen}
        onClose={() => setUI({ isCreateFolderModalOpen: false })}
        onSave={props.handleCreateFolder}
      />
      <RenameFolderModal
        currentName={folderActionTarget ? folderActionTarget.split(/[\\/]/).pop() || '' : ''}
        isOpen={isRenameFolderModalOpen}
        onClose={() => setUI({ isRenameFolderModalOpen: false })}
        onSave={props.handleRenameFolder}
      />
      <CreateFolderModal
        isOpen={isCreateAlbumModalOpen}
        onClose={() => setUI({ isCreateAlbumModalOpen: false })}
        onSave={(name) => props.handleCreateAlbumItem(name, 'album')}
        title={t('contextMenus.albums.newAlbum')}
        placeholder={t('modals.createAlbum.placeholder')}
        buttonText={t('modals.createFolder.create')}
      />
      <CreateFolderModal
        isOpen={isCreateAlbumGroupModalOpen}
        onClose={() => setUI({ isCreateAlbumGroupModalOpen: false })}
        onSave={(name) => props.handleCreateAlbumItem(name, 'group')}
        title={t('contextMenus.albums.newGroup')}
        placeholder={t('modals.createGroup.placeholder')}
        buttonText={t('modals.createFolder.create')}
      />
      <RenameFolderModal
        currentName={currentAlbumName}
        isOpen={isRenameAlbumModalOpen}
        onClose={() => setUI({ isRenameAlbumModalOpen: false })}
        onSave={props.handleRenameAlbumItem}
        title={isAlbumGroup ? t('contextMenus.albums.renameGroup') : t('contextMenus.albums.renameAlbum')}
        placeholder={isAlbumGroup ? t('modals.renameGroup.placeholder') : t('modals.renameAlbum.placeholder')}
      />
      <LightroomImportModal
        catalogPath={lightroomImportCatalog}
        refreshImageList={props.refreshImageList}
        onClose={() => setUI({ lightroomImportCatalog: null })}
        refreshAllFolderTrees={props.refreshAllFolderTrees}
      />
      <RenameFileModal
        filesToRename={renameTargetPaths}
        isOpen={isRenameFileModalOpen}
        onClose={() => setUI({ isRenameFileModalOpen: false })}
        onSave={props.handleSaveRename}
        onUndo={props.handleUndoRename}
      />
      <ConfirmModal {...confirmModalState} onClose={closeConfirmModal} />
      <DeleteChoicesModal
        {...deleteChoicesModalState}
        onClose={() =>
          setUI((state) => ({ deleteChoicesModalState: { ...state.deleteChoicesModalState, isOpen: false } }))
        }
      />
      <ImportSettingsModal
        fileCount={importSourcePaths.length}
        isOpen={isImportModalOpen}
        onClose={() => setUI({ isImportModalOpen: false })}
        onSave={props.handleStartImport}
        sourcePaths={importSourcePaths}
      />
      <CardImportModal />
      <MatchLookPicker />
      <CullingModal
        isOpen={cullingModalState.isOpen}
        onClose={() => setUI({ cullingModalState: { isOpen: false, pathsToCull: [] } })}
        imagePaths={cullingModalState.pathsToCull}
      />
      <DuplicatesModal
        isOpen={duplicatesModalState.isOpen}
        onClose={() => setUI({ duplicatesModalState: { isOpen: false, paths: [] } })}
        imagePaths={duplicatesModalState.paths}
        onMarkRejected={(paths) => {
          const undo = markExtrasRejected(useLibraryStore.getState().imageList, paths, props.handleSetFlag);
          toast.info(
            <div className="flex items-center gap-3">
              <span>
                {t('modals.duplicates.markedToast', {
                  extras: paths.length,
                  rejected: t('library.filters.flag.rejected'),
                  deleteRejected: t('contextMenus.library.deleteRejected'),
                })}
              </span>
              <button
                className="shrink-0 underline"
                onClick={() => {
                  undo();
                  toast.dismiss('duplicates-marked');
                }}
              >
                {t('library.filterExit.undo')}
              </button>
            </div>,
            { autoClose: 15000, toastId: 'duplicates-marked' },
          );
          setUI({ duplicatesModalState: { isOpen: false, paths: [] } });
        }}
      />
      <MergeBracketsModal />
      <CollageModal
        isOpen={collageModalState.isOpen}
        onClose={() => setUI({ collageModalState: { isOpen: false, sourceImages: [] } })}
        onSave={props.handleSaveCollage}
        sourceImages={collageModalState.sourceImages}
      />
      <TimelapseModal />
      <ProjectSwitcher />
      <OrganizeModals />
    </>
  );
}
