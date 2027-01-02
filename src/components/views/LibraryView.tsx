import { type PointerEvent as ReactPointerEvent, type ReactNode, useCallback, useEffect, useState } from 'react';
import { useShallow } from 'zustand/react/shallow';

import CommunityPage from '../panel/CommunityPage';
import MainLibrary from '../panel/MainLibrary';
import BottomBar from '../panel/BottomBar';
import LibraryPresentation from '../panel/library/LibraryPresentation';
import { CompactPanelSheet, LIBRARY_MOBILE_PANELS } from '../panel/PanelSwitcher';

import { releaseEscapeHandler, usableActivePanel, useUIStore } from '../../store/useUIStore';
import { useShownRatings } from '../../hooks/rapidroom/useShownRatings';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useEditorStore } from '../../store/useEditorStore';
import { selectAiModelDownloadStatus, useProcessStore } from '../../store/useProcessStore';
import { useSettingsStore } from '../../store/useSettingsStore';

import { ImageFile } from '../../types/library';
import { LibraryViewMode, ThumbnailAspectRatio, ThumbnailSize } from '../../types/settings';
import { Panel } from '../../types/ui';
import { GroupBadgeInfo, GroupId } from '../../utils/imageGrouping';
import { getImageFlag } from '../../utils/imageFlags';
import { guardOfflineCommand, offlineReason } from '../../utils/offlinePolicy';
import { Invokes } from '../../types/invokes';

interface LibraryViewProps {
  sortedImageList: ImageFile[];
  unfilteredCount: number;
  groupBadgeInfo: Map<GroupId, GroupBadgeInfo> | null;
  thumbnailSize: ThumbnailSize;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  libraryViewMode: LibraryViewMode;
  isAndroid: boolean;
  layoutMode: 'compact' | 'wide' | 'full';
  isResizing: boolean;
  compactEditorPanelHeight: number;
  compactEditorPanelCollapsedHeight: number;
  createResizeHandler: (stateKey: string, startSize: number) => (e: ReactPointerEvent<HTMLDivElement>) => void;
  createResizeResetHandler: (stateKey: string) => () => void;
  renderAppPanel: (panelId: Panel) => ReactNode;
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
  unfilteredCount,
  groupBadgeInfo,
  thumbnailSize,
  thumbnailAspectRatio,
  libraryViewMode,
  isAndroid,
  layoutMode,
  isResizing,
  compactEditorPanelHeight,
  compactEditorPanelCollapsedHeight,
  createResizeHandler,
  createResizeResetHandler,
  renderAppPanel,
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
  const { activeView, libraryPresentation, setPanel, setUI } = useUIStore(
    useShallow((state) => ({
      activeView: state.activeView,
      libraryPresentation: state.libraryPresentation,
      setPanel: state.setPanel,
      setUI: state.setUI,
    })),
  );
  const libraryPanel = useUIStore((state) => {
    const panel = usableActivePanel(state);
    return panel && LIBRARY_MOBILE_PANELS.includes(panel) ? panel : null;
  });
  const panelRequest = useUIStore((state) => state.panelRequest);
  const isCompactLibrary = layoutMode === 'compact' && activeView !== 'editor';
  const [isSheetOpen, setIsSheetOpen] = useState(false);
  const [seenPanelRequest, setSeenPanelRequest] = useState(panelRequest);
  if (panelRequest !== seenPanelRequest) {
    setSeenPanelRequest(panelRequest);
    setIsSheetOpen(isCompactLibrary && libraryPanel !== null);
  }
  const sheetPanel = isSheetOpen && isCompactLibrary ? libraryPanel : null;

  const {
    rootPaths,
    cardBrowseRoot,
    currentFolderPath,
    offlineFolder,
    libraryActivePath,
    multiSelectedPaths,
    imageList,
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
      isViewLoading: state.isViewLoading,
      isTreeLoading: state.isTreeLoading,
    })),
  );

  const imageRatings = useShownRatings();

  const { appSettings, supportedTypes, theme, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      supportedTypes: state.supportedTypes,
      theme: state.theme,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const { aiModelDownloadStatus, importState, isCopied, isPasted } = useProcessStore(
    useShallow((state) => ({
      aiModelDownloadStatus: selectAiModelDownloadStatus(state),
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

  const isSheetShown = sheetPanel !== null;

  useEffect(() => {
    if (!isSheetShown) return;
    const closeSheet = () => setIsSheetOpen(false);
    useUIStore.getState().setCustomEscapeHandler(closeSheet);
    return () => releaseEscapeHandler(closeSheet);
  }, [isSheetShown]);

  const bottomBar = (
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
  );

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
            appSettings={appSettings}
            currentFolderPath={currentFolderPath}
            groupBadgeInfo={groupBadgeInfo}
            imageList={sortedImageList}
            unfilteredCount={unfilteredCount}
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
        {rootPaths &&
          rootPaths.length > 0 &&
          (layoutMode === 'compact' ? (
            <CompactPanelSheet
              activePanel={sheetPanel}
              bottomBar={bottomBar}
              collapsedHeight={compactEditorPanelCollapsedHeight}
              height={compactEditorPanelHeight}
              isResizing={isResizing}
              onClose={() => setIsSheetOpen(false)}
              onPanelSelect={setPanel}
              onResize={createResizeHandler('compact', compactEditorPanelHeight)}
              onResizeReset={createResizeResetHandler('compact')}
              panels={LIBRARY_MOBILE_PANELS}
              renderPanel={renderAppPanel}
            />
          ) : (
            <div className="lights-out-chrome shrink-0">{bottomBar}</div>
          ))}
      </div>
    </div>
  );
}
