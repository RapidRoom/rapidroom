// RapidRoom-only app wiring: Lights Out chrome state and fullscreen sync,
// the assistant MCP bridge, the library view mode refresh, and the bundled
// callback props for RapidRoom's modals and library view.
//
// Extracted from App.tsx (glue plan #512, item 14) so the upstream app shell
// only keeps one hook call and prop spreads. Behaviour is unchanged.
import { useEffect, useRef } from 'react';
import { RapidRoomViewBoundary } from '../components/views/rapidroom/RapidRoomViewBoundary';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useUIStore } from '../store/useUIStore';
import type { LibraryViewMode } from '../types/settings';
import { createLightsOutFullscreenController } from '../utils/lightsOutFullscreen';
import { useMcpBridge } from './useMcpBridge';
import type { useAppNavigation } from './useAppNavigation';
import type { useFileOperations } from './useFileOperations';
import type { useLibraryActions } from './useLibraryActions';
import type { useProductivityActions } from './useProductivityActions';
import type { useSortedLibrary } from './useSortedLibrary';

type FileOperations = ReturnType<typeof useFileOperations>;
type LibraryActions = ReturnType<typeof useLibraryActions>;
type ProductivityActions = ReturnType<typeof useProductivityActions>;
type SortedLibrary = ReturnType<typeof useSortedLibrary>;
type AppNavigation = ReturnType<typeof useAppNavigation>;

export interface UseRapidRoomAppParams {
  isAndroid: boolean;
  savedLibraryViewMode: LibraryViewMode | null;
  handleLibraryRefresh: () => Promise<void>;
  handleOpenImage: AppNavigation['handleOpenImage'];
  requestDeletePaths: FileOperations['requestDeletePaths'];
  modals: Pick<ProductivityActions, 'handleApplyDenoise' | 'handleBatchDenoise' | 'handleSaveDenoisedImage'> &
    Pick<FileOperations, 'handleUndoRename'> &
    Pick<LibraryActions, 'refreshAllFolderTrees'>;
  libraryView: { matchingPhotoCount: SortedLibrary['total'] } & Pick<AppNavigation, 'handleBrowseCard'>;
}

export function useRapidRoomApp({
  isAndroid,
  savedLibraryViewMode,
  handleLibraryRefresh,
  handleOpenImage,
  requestDeletePaths,
  modals,
  libraryView,
}: UseRapidRoomAppParams) {
  const lightsOutMode = useUIStore((state) => state.lightsOutMode);

  const lightsOutFullscreenRef = useRef<ReturnType<typeof createLightsOutFullscreenController> | null>(null);
  useEffect(() => {
    if (isAndroid) return;
    const controller = lightsOutFullscreenRef.current ?? createLightsOutFullscreenController(getCurrentWindow());
    lightsOutFullscreenRef.current = controller;
    controller
      .setBlack(lightsOutMode === 'black')
      .catch((err) => console.error('Failed to sync Lights Out fullscreen:', err));
  }, [lightsOutMode, isAndroid]);

  const previousLibraryViewMode = useRef(savedLibraryViewMode);
  useEffect(() => {
    const previous = previousLibraryViewMode.current;
    previousLibraryViewMode.current = savedLibraryViewMode;
    if (previous !== null && savedLibraryViewMode !== null && previous !== savedLibraryViewMode) {
      void handleLibraryRefresh().catch((error) => console.error('Failed to reload library display mode:', error));
    }
  }, [savedLibraryViewMode, handleLibraryRefresh]);

  useMcpBridge(handleOpenImage, { requestDeletePaths, refreshImageList: handleLibraryRefresh });

  const rootClasses = (isWgpuActive: boolean) => [
    `lights-out-${lightsOutMode}`,
    isWgpuActive ? 'bg-transparent' : lightsOutMode !== 'off' ? 'bg-black' : 'bg-bg-primary',
  ];

  return {
    lightsOutMode,
    rootClasses,
    modalsProps: { ...modals, refreshImageList: handleLibraryRefresh },
    libraryViewProps: libraryView,
    ViewBoundary: RapidRoomViewBoundary,
  };
}
