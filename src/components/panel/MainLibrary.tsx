import { RAPIDROOM_REPO_URL, RAPIDROOM_VERSION, UPSTREAM_REPO_URL } from '../../utils/rapidroom';
import { isPathInCardRoot } from '../../utils/cardMode';
import { AlertTriangle, MemoryStick, Presentation } from 'lucide-react';
import SmartAlbumControls from './library/SmartAlbumControls';
import AiSearchBanner from './library/AiSearchBanner';
import React, { useState, useEffect, useMemo } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { open } from '@tauri-apps/plugin-shell';
import {
  CheckCheck,
  Folder,
  FolderInput,
  Home,
  Images,
  Loader2,
  RefreshCw,
  Settings,
  Search,
  Users,
  LayoutGrid,
  Columns,
  Rows3,
  X,
  HardDriveDownload,
  CloudOff,
} from 'lucide-react';
import clsx from 'clsx';
import CullingView from './library/CullingView';
import { motion, AnimatePresence } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import type { ParseKeys } from 'i18next';
import Button from '../ui/Button';
import { ThemeProps, THEMES, DEFAULT_THEME_ID } from '../../utils/themes';
import {
  AppSettings,
  LibraryViewMode,
  ThumbnailSize,
  ThumbnailAspectRatio,
  LibraryDisplayMode,
  THUMBNAIL_SIZE_STEPS,
} from '../../types/settings';
import { ImageFile } from '../../types/library';
import { GroupBadgeInfo, GroupId } from '../../utils/imageGrouping';
import { ImportState, Status } from '../../types/export';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { selectActiveSmartAlbum, useLibraryStore } from '../../store/useLibraryStore';
import {
  QUICK_ALBUM_ID,
  SystemView,
  isLibraryViewId,
  isPathsViewId,
  systemViewId,
  useNavigatorStore,
} from '../../store/useNavigatorStore';
import { reviewKindOf } from '../../store/useReviewStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { useShortcut } from '../../hooks/useShortcuts';
import { isSearchPending } from '../../hooks/useSortedLibrary';
import { useResolvedTheme } from '../../hooks/useResolvedTheme';
import SettingsPanel from './SettingsPanel';

import LibraryGrid from './library/LibraryGrid';
import EmptyFolderPhotos from '../ui/EmptyFolderPhotos';
import PhotoGroupsView from './library/PhotoGroupsView';
import { JobsMenu } from './library/JobsMenu';
import { SearchInput, ViewOptionsDropdown } from './library/LibraryHeader';
import FilterPills from './library/FilterPills';
import { executeAppAction } from '../../utils/appActions';
import { isPresentationImage } from '../../utils/libraryPresentation';
import { countDateMismatches, useFolderDateStore, useLoadFolderDateWindows } from '../../utils/folderDates';
import { sharpnessFilterActive } from '../../utils/focusScores';
import { usePendingValues } from '../../utils/rapidroom/pendingValues';
import { useLibraryFocusScores } from '../../hooks/useFocusScores';
import { useDropHiddenSelection } from '../../hooks/rapidroom/useDropHiddenSelection';
import { openCardImport } from '../../store/useCardImportStore';

const ALBUM_TITLE_PREFIX = 'Album: ';

const EMPTY_VIEW_KEYS: Partial<Record<SystemView, ParseKeys>> = {
  all: 'library.grid.emptyViews.all',
  recentlyAdded: 'library.grid.emptyViews.recentlyAdded',
  recentlyEdited: 'library.grid.emptyViews.recentlyEdited',
};

const emptyViewKey = (albumId: string | null): ParseKeys | null => {
  if (!albumId || albumId === QUICK_ALBUM_ID) return null;
  const view = (Object.keys(EMPTY_VIEW_KEYS) as Array<SystemView>).find((key) => systemViewId(key) === albumId);
  if (view) return EMPTY_VIEW_KEYS[view] ?? null;
  return isLibraryViewId(albumId) || isPathsViewId(albumId) ? 'library.grid.emptyViews.other' : null;
};

export interface MainLibraryProps {
  onBrowseCard?: () => void;
  cardBrowseRoot?: string | null;
  activePath: string | null;
  aiModelDownloadStatus: string | null;
  appSettings: AppSettings | null;
  currentFolderPath: string | null;
  groupBadgeInfo: Map<GroupId, GroupBadgeInfo> | null;
  imageList: Array<ImageFile>;
  unfilteredCount: number;
  imageRatings: Record<string, number>;
  importState: ImportState;
  isLoading: boolean;
  isAndroid: boolean;
  isTreeLoading: boolean;
  libraryViewMode: LibraryViewMode;
  multiSelectedPaths: Array<string>;
  onClearSelection(): void;
  onContextMenu(event: any, path: string): void;
  onNavigateToFolder(path: string): void;
  onContinueSession(): void;
  onEmptyAreaContextMenu(event: any): void;
  onGoHome(): void;
  onImageClick(path: string, event: any): void;
  onImageDoubleClick(path: string): void;
  onImportClick(): void;
  onLibraryRefresh(): void;
  onOpenFolder(): void;
  onSettingsChange(settings: AppSettings): Promise<void>;
  onThumbnailAspectRatioChange(aspectRatio: ThumbnailAspectRatio): void;
  onThumbnailSizeChange(size: ThumbnailSize): void;
  onRequestThumbnails?(paths: string[]): void;
  rootPaths: string[];
  setLibraryViewMode(mode: LibraryViewMode): void;
  theme: string;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  thumbnailSize: ThumbnailSize;
  onNavigateToCommunity(): void;
}

interface DisplayModeSwitchProps {
  displayMode: LibraryDisplayMode;
  setDisplayMode: (mode: LibraryDisplayMode) => void;
  isOffline?: boolean;
  t: any;
}

function DisplayModeSwitch({ displayMode, setDisplayMode, isOffline = false, t }: DisplayModeSwitchProps) {
  const options = useMemo(
    () => [
      {
        id: LibraryDisplayMode.Grid,
        Icon: LayoutGrid,
        tooltip: t('library.viewMode.grid', { defaultValue: 'Grid View' }),
      },
      {
        id: LibraryDisplayMode.List,
        Icon: Rows3,
        tooltip: t('library.viewMode.list', { defaultValue: 'List View' }),
      },
      {
        id: LibraryDisplayMode.Cull,
        Icon: Columns,
        tooltip: t('library.viewMode.culling', { defaultValue: 'Culling View' }),
      },
    ],
    [t],
  );

  const selectedIndex = options.findIndex((opt) => opt.id === displayMode);
  const safeIndex = selectedIndex >= 0 ? selectedIndex : 0;

  return (
    <div className="flex items-center bg-surface p-1 rounded-lg border border-border-color/20 h-14 w-40 select-none">
      <div className="relative flex w-full h-full">
        <motion.div
          className="absolute top-0 bottom-0 z-0 bg-bg-primary rounded-md shadow-sm"
          initial={false}
          animate={{
            x: `${safeIndex * 100}%`,
            width: `${100 / options.length}%`,
          }}
          transition={{ type: 'spring', bounce: 0.2, duration: 0.6 }}
        />
        {options.map((opt) => {
          const Icon = opt.Icon;
          const isActive = displayMode === opt.id;
          const disabled = isOffline && opt.id === LibraryDisplayMode.Cull;
          return (
            <button
              key={opt.id}
              onClick={() => setDisplayMode(opt.id)}
              disabled={disabled}
              className={`relative z-10 flex-1 h-full flex items-center justify-center rounded-md transition-colors duration-200 outline-none focus:outline-none ${
                isActive ? 'text-text-primary' : 'text-text-secondary hover:text-text-primary'
              }`}
              data-tooltip={disabled ? t('library.offline.actionUnavailable') : opt.tooltip}
              style={{ WebkitTapHighlightColor: 'transparent' }}
            >
              <Icon className="w-5 h-5" />
            </button>
          );
        })}
      </div>
    </div>
  );
}

function ThumbnailProgressCount() {
  const current = useProcessStore((state) => state.thumbnailProgress?.current ?? 0);
  const total = useProcessStore((state) => state.thumbnailProgress?.total ?? 0);
  return (
    <Text variant={TextVariants.small} color={TextColors.secondary} className="whitespace-nowrap">
      ({current}/{total})
    </Text>
  );
}

const compareVersions = (v1: string, v2: string) => {
  const parts1 = v1.split('.').map(Number);
  const parts2 = v2.split('.').map(Number);
  const len = Math.max(parts1.length, parts2.length);
  for (let i = 0; i < len; i++) {
    const p1 = parts1[i] || 0;
    const p2 = parts2[i] || 0;
    if (p1 < p2) return -1;
    if (p1 > p2) return 1;
  }
  return 0;
};

export default function MainLibrary(props: MainLibraryProps) {
  const { t } = useTranslation();
  const settingsShortcut = useShortcut('open_settings');
  const presentationShortcut = useShortcut('toggle_fullscreen');
  const setUI = useUIStore((state) => state.setUI);
  useLibraryFocusScores();
  const [appVersion, setAppVersion] = useState('');
  const [isUpdateAvailable, setIsUpdateAvailable] = useState(false);
  const [latestVersion, setLatestVersion] = useState('');
  const [isBusyDelayed, setIsBusyDelayed] = useState(false);
  const [isBusyLoaderMounted, setIsBusyLoaderMounted] = useState(false);
  const [isProgressHovered, setIsProgressHovered] = useState(false);
  const [selectionModeActive, setSelectionModeActive] = useState(false);
  const lightsOutMode = useUIStore((state) => state.lightsOutMode);
  const isCardFolder = isPathInCardRoot(props.currentFolderPath, props.cardBrowseRoot ?? null);
  const isSettingsOpen = useUIStore((state) => state.isSettingsOpen);
  const resolvedTheme = useResolvedTheme(props.theme);

  const offlineFolder = useLibraryStore((state) => state.offlineFolder);
  const isOffline = offlineFolder !== null;
  const savedDisplayMode = props.appSettings?.libraryDisplayMode || LibraryDisplayMode.Grid;
  const libraryDisplayMode =
    isOffline && savedDisplayMode === LibraryDisplayMode.Cull ? LibraryDisplayMode.Grid : savedDisplayMode;

  const setLibraryDisplayMode = (mode: LibraryDisplayMode) => {
    if (props.appSettings) {
      props.onSettingsChange({
        ...props.appSettings,
        libraryDisplayMode: mode,
      });
    }
  };

  const setLibrary = useLibraryStore((state) => state.setLibrary);
  const allImages = useLibraryStore((state) => state.imageList);
  const libraryRoots = useLibraryStore((state) => state.rootPaths);
  const allExif = useLibraryStore((state) => state.exifByPath);
  const folderDateWindows = useFolderDateStore((state) => state.windows);
  const captureShifts = props.appSettings?.folderCaptureTimeShiftMinutes;
  useLoadFolderDateWindows(allImages, libraryRoots);
  const dateMismatchCount = useMemo(
    () => countDateMismatches(allImages, folderDateWindows, allExif, captureShifts).total,
    [allImages, folderDateWindows, allExif, captureShifts],
  );
  const isAlbumOpen = useLibraryStore((state) => state.activeAlbumId !== null);
  const emptyViewText = useLibraryStore((state) => emptyViewKey(state.activeAlbumId));
  const isGridDropTarget = useNavigatorStore(
    (state) => !!state.fileDropFolder && state.fileDropFolder === props.currentFolderPath,
  );

  const isSystemView = useLibraryStore(
    (state) =>
      isLibraryViewId(state.activeAlbumId) ||
      isPathsViewId(state.activeAlbumId) ||
      state.activeAlbumId === QUICK_ALBUM_ID,
  );
  const activeAlbum = useLibraryStore(selectActiveSmartAlbum);
  const smartAlbumError = useLibraryStore((state) => state.smartAlbumError);
  const reviewKind = useLibraryStore((state) => reviewKindOf(state.activeAlbumId));
  const folderTitle =
    isSystemView && props.currentFolderPath?.startsWith(ALBUM_TITLE_PREFIX)
      ? props.currentFolderPath.slice(ALBUM_TITLE_PREFIX.length)
      : props.currentFolderPath;
  const isSearching = useLibraryStore((state) => isSearchPending(state, props.appSettings));
  const isReadingValues = usePendingValues((state) => state.reading);
  useDropHiddenSelection(props.imageList, !props.isLoading && !isSearching && !isReadingValues);
  const isFiltered = useLibraryStore(
    (state) =>
      state.searchCriteria.tags.length > 0 ||
      !!state.searchCriteria.text.trim() ||
      !!state.pathFilter ||
      state.similaritySearch !== null ||
      (!!state.filterCriteria.denoiseStatus && state.filterCriteria.denoiseStatus !== 'all') ||
      !!state.filterCriteria.dateMismatch ||
      sharpnessFilterActive(state.filterCriteria),
  );

  const translatedThumbnailAspectRatioOptions = useMemo(
    () => [
      { id: ThumbnailAspectRatio.Contain, label: t('library.thumbnailFit.originalRatio') },
      { id: ThumbnailAspectRatio.Cover, label: t('library.thumbnailFit.fillSquare') },
      { id: ThumbnailAspectRatio.Justified, label: t('library.thumbnailFit.justified') },
    ],
    [t],
  );

  const translatedSortOptions = useMemo(
    () => [
      { key: 'name', label: t('library.sort.fileName') },
      { key: 'date', label: t('library.sort.dateModified') },
      { key: 'rating', label: t('library.sort.rating') },
      { key: 'date_taken', label: t('library.sort.dateTaken') },
      { key: 'folder_date', label: t('library.sort.folderDate') },
      { key: 'sharpness', label: t('library.sort.sharpness') },
      { key: 'focal_length', label: t('library.sort.focalLength') },
      { key: 'iso', label: t('library.sort.iso') },
      { key: 'shutter_speed', label: t('library.sort.shutterSpeed') },
      { key: 'aperture', label: t('library.sort.aperture') },
      { key: 'edited', label: t('library.sort.editedStatus') },
    ],
    [t],
  );

  const hasThumbnailWork = useProcessStore((state) => (state.thumbnailProgress?.total ?? 0) > 0);
  const isGeneratingThumbnails = useProcessStore(
    (state) =>
      (state.thumbnailProgress?.total ?? 0) > 0 &&
      (state.thumbnailProgress?.current ?? 0) < (state.thumbnailProgress?.total ?? 0),
  );
  const isBusy = props.isLoading || isGeneratingThumbnails || isSearching;

  useEffect(() => {
    let timer: number | undefined;

    if (isBusy) {
      timer = window.setTimeout(() => setIsBusyDelayed(true), 1000);
    } else {
      timer = window.setTimeout(() => setIsBusyDelayed(false), 500);
    }

    return () => clearTimeout(timer);
  }, [isBusy]);

  useEffect(() => {
    if (isBusyDelayed) {
      setIsBusyLoaderMounted(true);
    }
  }, [isBusyDelayed]);

  useEffect(() => {
    getVersion()
      .then(setAppVersion)
      .catch((error) => console.error('Failed to read app version:', error));
  }, []);

  const settingsLoaded = !!props.appSettings;
  const checkForUpdates = props.appSettings?.checkForUpdates ?? true;

  useEffect(() => {
    if (!appVersion || !settingsLoaded || !checkForUpdates) return;

    let cancelled = false;
    const checkVersion = async () => {
      try {
        const response = await fetch('https://api.github.com/repos/RapidRoom/rapidroom/releases/latest');
        // A new or private repository may have no publicly available release.
        if (response.status === 404) return;
        if (!response.ok) {
          console.error('Failed to fetch latest release info from GitHub.');
          return;
        }
        const data = await response.json();
        const latestTag = data.tag_name;
        if (!latestTag || cancelled) return;

        const latestVersionStr = latestTag.startsWith('v') ? latestTag.substring(1) : latestTag;
        setLatestVersion(latestVersionStr);
        setIsUpdateAvailable(compareVersions(RAPIDROOM_VERSION, latestVersionStr) < 0);
      } catch (error) {
        console.error('Error checking for updates:', error);
      }
    };

    checkVersion();
    return () => {
      cancelled = true;
      setLatestVersion('');
      setIsUpdateAvailable(false);
    };
  }, [appVersion, settingsLoaded, checkForUpdates]);

  if (!props.rootPaths || props.rootPaths.length === 0) {
    if (!props.appSettings) {
      return null;
    }
    const hasLastPath = !!props.appSettings.lastRootPath || !!props.appSettings.rootFolders?.length;
    const selectedTheme: ThemeProps | undefined =
      THEMES.find((t: ThemeProps) => t.id === resolvedTheme) ||
      THEMES.find((t: ThemeProps) => t.id === DEFAULT_THEME_ID);
    const splashImage = selectedTheme?.splashImage;

    return (
      <div className="flex-1 flex h-full p-2 bg-transparent">
        <div className="flex w-full h-full bg-bg-secondary rounded-lg border border-border-color/25 overflow-hidden">
          <div className="w-1/2 hidden md:block relative overflow-hidden bg-black">
            <AnimatePresence>
              <motion.img
                alt="Splash screen background"
                className="absolute inset-0 w-full h-full object-cover"
                key={splashImage}
                src={splashImage}
              />
            </AnimatePresence>
          </div>

          <div className="w-full md:w-1/2 relative overflow-hidden isolate rounded-lg md:rounded-l-none md:rounded-r-lg">
            <div className="absolute inset-0 -z-10 pointer-events-none overflow-hidden rounded-lg md:rounded-l-none md:rounded-r-lg">
              <AnimatePresence>
                {splashImage && (
                  <motion.img
                    key={splashImage + '-ambient'}
                    src={splashImage}
                    className="absolute inset-0 w-full h-full object-cover blur-2xl opacity-50 pointer-events-none scale-110"
                    aria-hidden="true"
                  />
                )}
              </AnimatePresence>
              <div className="absolute inset-0 bg-bg-secondary/90"></div>
            </div>

            <div className="w-full h-full flex flex-col p-8 lg:p-16 overflow-y-auto custom-scrollbar relative z-10">
              {isSettingsOpen && props.appSettings ? (
                <SettingsPanel
                  appSettings={props.appSettings}
                  onBack={() => setUI({ isSettingsOpen: false })}
                  onLibraryRefresh={props.onLibraryRefresh}
                  onSettingsChange={props.onSettingsChange}
                  rootPaths={props.rootPaths}
                />
              ) : (
                <>
                  <div className="my-auto text-left relative z-10">
                    <div className="flex items-center gap-4">
                      <img src="/rapidroom-logo.png" alt="" className="w-14 h-14 shrink-0" draggable={false} />
                      <Text variant={TextVariants.displayLarge}>{t('library.splash.brand')}</Text>
                    </div>
                    <Text
                      variant={TextVariants.heading}
                      color={TextColors.secondary}
                      weight={TextWeights.normal}
                      className="mb-10 max-w-md drop-shadow-sm"
                    >
                      {hasLastPath ? (
                        <>
                          {t('library.splash.welcomeBack')}
                          <br />
                          {t('library.splash.welcomeBackDesc')}
                        </>
                      ) : props.isAndroid ? (
                        t('library.splash.descriptionAndroid')
                      ) : (
                        t('library.splash.descriptionDesktop')
                      )}
                    </Text>
                    <div className="flex flex-col w-full max-w-xs gap-4 relative z-10">
                      {hasLastPath && (
                        <Button
                          className="rounded-md h-11 w-full flex justify-center items-center shadow-md transition-transform duration-200 hover:scale-[1.01] active:scale-[.98]"
                          onClick={props.onContinueSession}
                          size="lg"
                        >
                          <RefreshCw size={20} className="mr-2" /> {t('library.splash.continueSession')}
                        </Button>
                      )}
                      <div className="flex items-center gap-2">
                        <Button
                          className={`rounded-md grow flex justify-center items-center shadow-md h-11 transition-transform duration-200 hover:scale-[1.01] active:scale-[.98] ${
                            hasLastPath ? 'bg-surface text-text-primary' : ''
                          }`}
                          onClick={props.onOpenFolder}
                          size="lg"
                        >
                          <Folder size={20} className="mr-2" />
                          {props.isAndroid
                            ? t('library.splash.openLibrary')
                            : hasLastPath
                              ? t('library.splash.addFolder')
                              : t('library.splash.openFolder')}
                        </Button>
                        <Button
                          className="px-3 bg-surface text-text-primary shadow-md h-11 transition-transform duration-200 hover:scale-[1.03] active:scale-[.96]"
                          onClick={() => setUI({ isSettingsOpen: true })}
                          size="lg"
                          data-tooltip={t('settings.general.title')}
                          {...settingsShortcut}
                          variant="ghost"
                        >
                          <Settings size={20} />
                        </Button>
                      </div>
                      {!props.isAndroid && (
                        <Button
                          className="rounded-md h-11 w-full flex justify-center items-center bg-surface text-text-primary shadow-md transition-transform duration-200 hover:scale-[1.01] active:scale-[.98]"
                          onClick={props.onBrowseCard}
                          size="lg"
                        >
                          <MemoryStick size={20} className="mr-2" /> {t('library.cardMode.browse')}
                        </Button>
                      )}
                      {!props.isAndroid && (
                        <Button
                          className="rounded-md h-11 w-full flex justify-center items-center bg-surface text-text-primary shadow-md transition-transform duration-200 hover:scale-[1.01] active:scale-[.98]"
                          onClick={() => void openCardImport()}
                          size="lg"
                        >
                          <HardDriveDownload size={20} className="mr-2" /> {t('modals.cardImport.title')}
                        </Button>
                      )}
                    </div>
                  </div>

                  <Text
                    variant={TextVariants.small}
                    as="div"
                    className="absolute bottom-8 left-8 lg:left-16 space-y-1 z-10 drop-shadow-sm"
                  >
                    <p>
                      {t('library.splash.photoBy')}{' '}
                      <a
                        href="https://github.com/yojen7"
                        className="hover:underline"
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        {'yojen7'}
                      </a>
                    </p>
                    {appVersion && (
                      <div className="flex items-center space-x-2">
                        <p>
                          <span
                            className={`group transition-all duration-300 ease-in-out rounded-md py-1 ${
                              isUpdateAvailable
                                ? 'cursor-pointer border border-yellow-500 px-2 hover:bg-yellow-500/20'
                                : ''
                            }`}
                            onClick={() => {
                              if (isUpdateAvailable) {
                                open(`${RAPIDROOM_REPO_URL}/releases/latest`);
                              }
                            }}
                            data-tooltip={
                              isUpdateAvailable
                                ? t('library.splash.downloadVersion', { version: latestVersion })
                                : latestVersion
                                  ? t('library.splash.latestVersion')
                                  : undefined
                            }
                          >
                            <span className={isUpdateAvailable ? 'group-hover:hidden' : ''}>
                              {t('library.splash.rapidroomVersion', { version: appVersion })}
                            </span>
                            {isUpdateAvailable && (
                              <span className="hidden group-hover:inline text-yellow-400">
                                {t('library.splash.newVersionAvailable')}
                              </span>
                            )}
                          </span>
                        </p>
                        <span>-</span>
                        <p>
                          {t('library.splash.communityBuildOf')}{' '}
                          <a
                            href={UPSTREAM_REPO_URL}
                            className="hover:underline"
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            RapidRAW
                          </a>{' '}
                          {t('library.splash.upstreamBy')}{' '}
                          <a
                            href="https://github.com/CyberTimon"
                            className="hover:underline"
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            Timon Käch
                          </a>
                        </p>
                      </div>
                    )}
                    <p>
                      <a
                        href={RAPIDROOM_REPO_URL}
                        className="hover:underline"
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        {t('library.splash.contribute')}
                      </a>
                      <span className="mx-1">·</span>
                      <a
                        href="https://ko-fi.com/cybertimon"
                        className="hover:underline"
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        {t('library.splash.supportUpstream')}
                      </a>
                    </p>
                  </Text>
                </>
              )}
            </div>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      className={clsx(
        'lights-out-content relative z-20 flex-1 flex flex-col min-w-0 min-h-0 rounded-lg overflow-visible',
        lightsOutMode !== 'off' ? 'bg-black' : 'bg-bg-secondary',
        isGridDropTarget && 'ring-2 ring-inset ring-accent/60',
      )}
      data-library-grid
    >
      <header
        className="lights-out-chrome p-3 shrink-0 flex flex-wrap justify-between items-center border-b border-surface gap-x-4 gap-y-2"
        onMouseEnter={() => setIsProgressHovered(true)}
        onMouseLeave={() => setIsProgressHovered(false)}
      >
        {selectionModeActive && props.isAndroid ? (
          <>
            <div className="min-w-0">
              <Text variant={TextVariants.headline}>{t('library.header.selectItems')}</Text>
            </div>
            <div className="flex items-center gap-3 shrink-0">
              {props.multiSelectedPaths.length < props.imageList.length && (
                <Button
                  className="h-12 px-4 bg-surface text-text-primary shadow-none"
                  onClick={() => setLibrary({ multiSelectedPaths: props.imageList.map((img: ImageFile) => img.path) })}
                >
                  <CheckCheck size={16} className="mr-2" />
                  {t('library.header.selectAll')}
                </Button>
              )}
              {props.multiSelectedPaths.length === props.imageList.length && props.imageList.length > 0 && (
                <Button
                  className="h-12 px-4 bg-surface text-text-primary shadow-none"
                  onClick={() => setLibrary({ multiSelectedPaths: [] })}
                >
                  {t('library.header.deselectAll')}
                </Button>
              )}
              <Button
                className="h-12 px-4 bg-surface text-text-primary shadow-none"
                onClick={() => {
                  setSelectionModeActive(false);
                  if (props.multiSelectedPaths.length > 0) props.onClearSelection();
                }}
              >
                <X size={16} className="mr-2" />
                {t('library.header.cancel')}
              </Button>
            </div>
          </>
        ) : (
          <>
            <div className="flex-1 min-w-min">
              <Text variant={TextVariants.headline}>{t('library.header.title')}</Text>
              <p className="text-sm text-text-secondary tabular-nums" data-testid="library-photo-count">
                {t(isFiltered ? 'library.photoCounts.filtered' : 'library.photoCounts.total', {
                  count: isFiltered ? props.imageList.length : props.unfilteredCount,
                  total: props.unfilteredCount,
                })}
                {props.libraryViewMode === LibraryViewMode.Recursive && ` ${t('library.photoCounts.recursive')}`}
                {dateMismatchCount > 0 && ` · ${t('library.items.dateMismatchCount', { count: dateMismatchCount })}`}
              </p>
              {isCardFolder && (
                <div
                  className="mt-1 flex items-center gap-1 text-xs min-w-0"
                  data-tooltip={t('library.cardMode.badgeTooltip')}
                  role="status"
                >
                  <MemoryStick size={14} className="text-emerald-400 shrink-0" />
                  <span className="font-semibold text-emerald-400 whitespace-nowrap">
                    {t('library.cardMode.badge')}
                  </span>
                  <span className="w-0 flex-1 truncate text-text-secondary">· {t('library.cardMode.badgeDetail')}</span>
                </div>
              )}

              {!props.isAndroid && (
                <div className="flex w-0 min-w-full items-center gap-2">
                  {folderTitle ? (
                    <Text className="truncate" data-tooltip={folderTitle}>
                      {folderTitle}
                    </Text>
                  ) : (
                    <p className="text-sm invisible select-none pointer-events-none h-5 overflow-hidden"></p>
                  )}

                  <div
                    className={`flex items-center gap-2 overflow-hidden transition-all duration-300 whitespace-nowrap ${
                      isBusyDelayed ? 'max-w-xs opacity-100' : 'max-w-0 opacity-0'
                    }`}
                    onTransitionEnd={(e) => {
                      if (e.propertyName === 'opacity' && !isBusyDelayed) {
                        setIsBusyLoaderMounted(false);
                      }
                    }}
                  >
                    {isBusyLoaderMounted && <Loader2 size={14} className="animate-spin text-text-secondary shrink-0" />}
                    <div
                      className={`flex items-center transition-all duration-300 ease-out overflow-hidden ${
                        isProgressHovered && isBusyDelayed && hasThumbnailWork
                          ? 'max-w-xs opacity-100'
                          : 'max-w-0 opacity-0'
                      }`}
                    >
                      <ThumbnailProgressCount />
                    </div>
                  </div>
                </div>
              )}
            </div>
            <div className="contents">
              <div className="ms-auto flex max-w-full shrink-0 flex-wrap items-center justify-end gap-x-4 gap-y-2">
                {props.imageList.some(isPresentationImage) && (
                  <Button
                    variant="ghost"
                    disabled={isOffline}
                    aria-label={t('library.presentation.title')}
                    data-tooltip={isOffline ? t('library.offline.actionUnavailable') : t('library.presentation.title')}
                    onClick={() => executeAppAction('toggle_fullscreen')}
                    {...presentationShortcut}
                  >
                    <Presentation size={18} />
                  </Button>
                )}
                <DisplayModeSwitch
                  displayMode={libraryDisplayMode}
                  setDisplayMode={setLibraryDisplayMode}
                  isOffline={isOffline}
                  t={t}
                />
              </div>

              <div className="ms-auto flex max-w-full flex-wrap items-center justify-end bg-surface p-1 rounded-lg gap-1 border border-border-color/20">
                <SearchInput />
                <SmartAlbumControls />
                <ViewOptionsDropdown
                  libraryViewMode={props.libraryViewMode}
                  onSelectSize={props.onThumbnailSizeChange}
                  onSelectAspectRatio={props.onThumbnailAspectRatioChange}
                  onLibraryRefresh={props.onLibraryRefresh}
                  setLibraryViewMode={props.setLibraryViewMode}
                  thumbnailSize={props.thumbnailSize}
                  thumbnailAspectRatio={props.thumbnailAspectRatio}
                  thumbnailSizeOptions={THUMBNAIL_SIZE_STEPS}
                  thumbnailAspectRatioOptions={translatedThumbnailAspectRatioOptions}
                  sortOptions={translatedSortOptions}
                />
                <JobsMenu onNavigateToFolder={props.onNavigateToFolder} />
                {props.isAndroid && (
                  <Button
                    className="h-12 w-12 bg-accent text-button-text shadow-none p-0 flex items-center justify-center"
                    onClick={() => setSelectionModeActive(true)}
                    data-tooltip={t('library.tooltips.select')}
                  >
                    <CheckCheck className="w-6 h-6" />
                  </Button>
                )}
                {!props.isAndroid && (
                  <Button
                    className="h-12 w-12 bg-transparent text-text-primary shadow-none p-0 flex items-center justify-center"
                    onClick={props.onNavigateToCommunity}
                    data-tooltip={t('library.tooltips.communityPresets')}
                  >
                    <Users className="w-5 h-5" />
                  </Button>
                )}
                {!props.isAndroid && !props.cardBrowseRoot && props.onBrowseCard && (
                  <Button onClick={props.onBrowseCard} data-tooltip={t('library.cardMode.browseTooltip')}>
                    <MemoryStick className="h-5 w-5" />
                  </Button>
                )}
                <Button
                  className="h-12 w-12 bg-transparent text-text-primary shadow-none p-0 flex items-center justify-center"
                  onClick={props.onGoHome}
                  data-tooltip={t('library.tooltips.goHome')}
                >
                  <Home className="w-5 h-5" />
                </Button>
              </div>
            </div>
          </>
        )}
      </header>

      <FilterPills />
      {offlineFolder && (
        <div
          className="mx-3 mt-3 flex shrink-0 items-center gap-3 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-sm text-text-primary"
          role="status"
          data-testid="offline-folder-banner"
        >
          <CloudOff size={18} className="shrink-0 text-amber-400" />
          <div className="min-w-0 flex-1">
            <div className="font-semibold">
              {offlineFolder.snapshotAt === null
                ? t('library.offline.folderTooltip')
                : t('library.offline.banner', { date: new Date(offlineFolder.snapshotAt * 1000).toLocaleString() })}
            </div>
            <div className="text-xs text-text-secondary">
              {t('library.offline.actionUnavailable')}
              {offlineFolder.truncated && <> {t('library.offline.partial')}</>}
            </div>
          </div>
          <Button
            variant="ghost"
            className="shrink-0 bg-surface px-3 py-1.5 text-xs"
            disabled={props.isLoading}
            onClick={props.onLibraryRefresh}
          >
            <RefreshCw size={14} className={props.isLoading ? 'animate-spin' : ''} />
            {t('library.offline.retry')}
          </Button>
        </div>
      )}
      <AiSearchBanner />
      {activeAlbum?.type === 'smart' && smartAlbumError ? (
        <div className="flex-1 flex flex-col items-center justify-center text-center p-8">
          <AlertTriangle className="h-12 w-12 text-text-secondary mb-4" />
          <Text variant={TextVariants.heading} color={TextColors.secondary}>
            {t(
              smartAlbumError === 'folderUnavailable'
                ? 'library.smartAlbums.folderUnavailable'
                : 'library.smartAlbums.unsupportedVersion',
            )}
          </Text>
          <Text className="mt-2 max-w-sm" color={TextColors.secondary}>
            {smartAlbumError === 'folderUnavailable'
              ? t('library.smartAlbums.folderUnavailableDescription', { path: activeAlbum.rules.scope.path })
              : t('library.smartAlbums.unsupportedVersionDescription')}
          </Text>
        </div>
      ) : props.imageList.length > 0 || (reviewKind && !props.isLoading && !isSearching) ? (
        reviewKind ? (
          <PhotoGroupsView
            {...props}
            kind={reviewKind}
            isFiltered={isFiltered}
            selectionModeActive={selectionModeActive}
          />
        ) : libraryDisplayMode === LibraryDisplayMode.Cull ? (
          <CullingView {...props} />
        ) : (
          <LibraryGrid
            {...props}
            libraryDisplayMode={libraryDisplayMode}
            selectionModeActive={selectionModeActive}
            thumbnailSizeOptions={THUMBNAIL_SIZE_STEPS}
          />
        )
      ) : props.aiModelDownloadStatus || props.importState.status === Status.Importing ? (
        <div className="flex-1 flex flex-col items-center justify-center" onContextMenu={props.onEmptyAreaContextMenu}>
          <Loader2 className="h-12 w-12 text-secondary animate-spin mb-4" />
          <Text variant={TextVariants.heading} color={TextColors.secondary}>
            {props.aiModelDownloadStatus
              ? t('library.status.downloading', { status: props.aiModelDownloadStatus })
              : props.importState?.progress?.total && props.importState.progress.total > 0
                ? t('library.status.importing', {
                    current: props.importState.progress?.current,
                    total: props.importState.progress?.total,
                  })
                : t('library.status.processing')}
          </Text>
          <Text className="mt-2">{t('library.status.moment')}</Text>
        </div>
      ) : props.isLoading || isSearching || (isFiltered && isReadingValues) ? (
        <div className="flex-1" onContextMenu={props.onEmptyAreaContextMenu} />
      ) : props.unfilteredCount === 0 &&
        props.currentFolderPath &&
        !isAlbumOpen &&
        props.libraryViewMode === LibraryViewMode.Flat ? (
        <div className="flex-1 flex items-center justify-center p-8" onContextMenu={props.onEmptyAreaContextMenu}>
          <EmptyFolderPhotos
            key={props.currentFolderPath}
            path={props.currentFolderPath}
            onShowSubfolders={() => props.setLibraryViewMode(LibraryViewMode.Recursive)}
          />
        </div>
      ) : isFiltered ? (
        <div
          className="flex-1 flex flex-col items-center justify-center text-text-secondary text-center"
          onContextMenu={props.onEmptyAreaContextMenu}
        >
          <Search className="h-12 w-12 text-secondary mb-4" />
          <Text variant={TextVariants.heading} color={TextColors.secondary}>
            {t('library.search.noResults')}
          </Text>
        </div>
      ) : (
        <div className="flex-1 flex flex-col items-center justify-center" onContextMenu={props.onEmptyAreaContextMenu}>
          <Images className="h-12 w-12 mb-4 text-text-secondary" />
          <Text>
            {emptyViewText
              ? t(emptyViewText)
              : isAlbumOpen
                ? t('library.grid.emptyAlbum')
                : t('library.grid.emptyFolder')}
          </Text>
        </div>
      )}
      {props.isAndroid && (
        <Button
          className="absolute bottom-18 right-8 h-12 w-12 bg-accent text-button-text shadow-lg p-0 flex items-center justify-center z-50 border border-border-color/50"
          disabled={isOffline}
          onClick={(e) => {
            e.stopPropagation();
            props.onImportClick();
          }}
          data-tooltip={isOffline ? t('library.offline.actionUnavailable') : t('library.tooltips.importImages')}
        >
          <FolderInput className="w-6 h-6" />
        </Button>
      )}
    </div>
  );
}
