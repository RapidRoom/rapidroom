import { useCallback } from 'react';
import { useShallow } from 'zustand/react/shallow';

import CommunityPage from '../panel/CommunityPage';
import MainLibrary from '../panel/MainLibrary';
import BottomBar from '../panel/BottomBar';
import LibraryPresentation from '../panel/library/LibraryPresentation';

import { useUIStore } from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useEditorStore } from '../../store/useEditorStore';
import { selectAiModelDownloadStatus, selectAiTaggingJob, useProcessStore } from '../../store/useProcessStore';
import { useSettingsStore } from '../../store/useSettingsStore';

import { ImageFile } from '../../types/library';
import { LibraryViewMode, ThumbnailAspectRatio, ThumbnailSize } from '../../types/settings';
import { GroupBadgeInfo, GroupId } from '../../utils/imageGrouping';
import { getImageFlag } from '../../utils/imageFlags';
import { guardOfflineCommand, offlineReason } from '../../utils/offlinePolicy';
import { Invokes } from '../../types/invokes';

interface LibraryViewProps {
  sortedImageList: ImageFile[];
  matchingPhotoCount: number;
  groupBadgeInfo: Map<GroupId, GroupBadgeInfo> | null;
  thumbnailSize: ThumbnailSize;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  libraryViewMode: LibraryViewMode;
  isAndroid: boolean;
  layoutMode: 'compact' | 'wide' | 'full';
  setThumbnailSize: (size: ThumbnailSize) => void;
  setThumbnailAspectRatio: (ratio: ThumbnailAspectRatio) => void;
  setLibraryViewMode: (mode: LibraryViewMode) => void;
  handleClearSelection: () => void;
  handleLibraryImageSingleClick: (...args: any) => void;
  handleImageSelect: (...args: any) => void;
  handleRate: (...args: any) => void;
  handleThumbnailContextMenu: (...args: any) => void;
  handleMainLibraryContextMenu: (...args: any) => void;
  handleContinueSession: (...args: any) => void;
  handleGoHome: (...args: any) => void;
  handleOpenFolder: (...args: any) => void;
  handleBrowseCard: () => void;
  handleNavigateToFolder: (path: string) => void;
  handleImportClick: (path: string) => void;
  handleLibraryRefresh: () => Promise<void>;
  handleCopyAdjustments: () => void;
  handlePasteAdjustments: () => void;
  handleResetAdjustments: () => void;
  requestThumbnails: any;
}

export default function LibraryView({
  sortedImageList,
  matchingPhotoCount,
  groupBadgeInfo,
  thumbnailSize,
  thumbnailAspectRatio,
  libraryViewMode,
  isAndroid,
  layoutMode,
  setThumbnailSize,
  setThumbnailAspectRatio,
  setLibraryViewMode,
  handleClearSelection,
  handleLibraryImageSingleClick,
  handleImageSelect,
  handleRate,
  handleThumbnailContextMenu,
  handleMainLibraryContextMenu,
  handleContinueSession,
  handleGoHome,
  handleOpenFolder,
  handleBrowseCard,
  handleNavigateToFolder,
  handleImportClick,
  handleLibraryRefresh,
  handleCopyAdjustments,
  handlePasteAdjustments,
  handleResetAdjustments,
  requestThumbnails,
}: LibraryViewProps) {
  const { activeView, libraryPresentation, setUI } = useUIStore(
    useShallow((state) => ({
      activeView: state.activeView,
      libraryPresentation: state.libraryPresentation,
      setUI: state.setUI,
    })),
  );

  const {
    rootPaths,
    cardBrowseRoot,
    currentFolderPath,
    offlineFolder,
    libraryActivePath,
    multiSelectedPaths,
    imageList,
    imageRatings,
    isViewLoading,
    isTreeLoading,
  } = useLibraryStore(
    useShallow((state) => ({
      rootPaths: state.rootPaths,
      cardBrowseRoot: state.cardBrowseRoot,
      currentFolderPath: state.currentFolderPath,
      offlineFolder: state.offlineFolder,
      libraryActivePath: state.libraryActivePath,
      multiSelectedPaths: state.multiSelectedPaths,
      imageList: state.imageList,
      imageRatings: state.imageRatings,
      isViewLoading: state.isViewLoading,
      isTreeLoading: state.isTreeLoading,
    })),
  );

  const { appSettings, supportedTypes, theme, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      supportedTypes: state.supportedTypes,
      theme: state.theme,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const { aiModelDownloadStatus, aiTaggingJob, importState, isCopied, isPasted } = useProcessStore(
    useShallow((state) => ({
      aiModelDownloadStatus: selectAiModelDownloadStatus(state),
      aiTaggingJob: selectAiTaggingJob(state),
      importState: state.importState,
      isCopied: state.isCopied,
      isPasted: state.isPasted,
    })),
  );

  const handleMainLibraryImportClick = useCallback(
    () => handleImportClick(currentFolderPath as string),
    [handleImportClick, currentFolderPath],
  );
  const handleNavigateToCommunity = useCallback(() => setUI({ activeView: 'community' }), [setUI]);
  const isOffline = offlineFolder !== null;
  const disabledReason = isOffline ? offlineReason() : undefined;

  return (
    <div className="flex flex-row grow h-full min-h-0">
      {activeView === 'library' && libraryPresentation && (
        <LibraryPresentation session={libraryPresentation} requestThumbnails={requestThumbnails} />
      )}
      <div className="flex-1 flex flex-col min-w-0 min-h-0 gap-2">
        {activeView === 'community' ? (
          <CommunityPage
            onBackToLibrary={() => setUI({ activeView: 'library' })}
            supportedTypes={supportedTypes}
            imageList={sortedImageList}
            currentFolderPath={currentFolderPath}
          />
        ) : (
          <MainLibrary
            activePath={libraryActivePath}
            aiModelDownloadStatus={aiModelDownloadStatus}
            aiTaggingJob={aiTaggingJob}
            appSettings={appSettings}
            currentFolderPath={currentFolderPath}
            groupBadgeInfo={groupBadgeInfo}
            imageList={sortedImageList}
            matchingPhotoCount={matchingPhotoCount}
            imageRatings={imageRatings}
            importState={importState}
            isLoading={isViewLoading}
            isTreeLoading={isTreeLoading}
            isAndroid={isAndroid}
            libraryViewMode={libraryViewMode}
            multiSelectedPaths={multiSelectedPaths}
            onClearSelection={handleClearSelection}
            onContextMenu={handleThumbnailContextMenu}
            onNavigateToFolder={handleNavigateToFolder}
            onContinueSession={handleContinueSession}
            onEmptyAreaContextMenu={handleMainLibraryContextMenu}
            onGoHome={handleGoHome}
            onImageClick={handleLibraryImageSingleClick}
            onImageDoubleClick={handleImageSelect}
            onImportClick={handleMainLibraryImportClick}
            onLibraryRefresh={handleLibraryRefresh}
            onOpenFolder={handleOpenFolder}
            onBrowseCard={handleBrowseCard}
            cardBrowseRoot={cardBrowseRoot}
            onSettingsChange={handleSettingsChange}
            onThumbnailAspectRatioChange={setThumbnailAspectRatio}
            onThumbnailSizeChange={setThumbnailSize}
            onRequestThumbnails={requestThumbnails}
            rootPaths={rootPaths}
            setLibraryViewMode={setLibraryViewMode}
            theme={theme}
            thumbnailAspectRatio={thumbnailAspectRatio}
            thumbnailSize={thumbnailSize}
            onNavigateToCommunity={handleNavigateToCommunity}
          />
        )}
        {rootPaths && rootPaths.length > 0 && (
          <div className="lights-out-chrome shrink-0">
            <BottomBar
              isCopied={isCopied}
              isCopyDisabled={isOffline || multiSelectedPaths.length === 0}
              isExportDisabled={isOffline || multiSelectedPaths.length === 0}
              isLibraryView={true}
              layoutMode={layoutMode}
              isPasted={isPasted}
              isPasteDisabled={
                isOffline || useEditorStore.getState().copiedAdjustments === null || multiSelectedPaths.length === 0
              }
              isRatingDisabled={isOffline || multiSelectedPaths.length === 0}
              isResetDisabled={isOffline || multiSelectedPaths.length === 0}
              disabledReason={disabledReason}
              multiSelectedPaths={multiSelectedPaths}
              onCopy={handleCopyAdjustments}
              onExportClick={() => {
                if (!guardOfflineCommand(Invokes.ExportImages)) return;
                setUI((state) => ({ isLibraryExportPanelVisible: !state.isLibraryExportPanelVisible }));
              }}
              onOpenCopyPasteSettings={() => setUI({ isCopyPasteSettingsModalOpen: true })}
              onPaste={() => handlePasteAdjustments()}
              onRate={handleRate}
              onReset={() => handleResetAdjustments()}
              rating={imageRatings[libraryActivePath || ''] || 0}
              flag={getImageFlag(imageList, libraryActivePath)}
              thumbnailAspectRatio={thumbnailAspectRatio}
              totalImages={imageList.length}
            />
          </div>
        )}
      </div>
    </div>
  );
}
