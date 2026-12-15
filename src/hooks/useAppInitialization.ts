import { useResolvedTheme } from './useResolvedTheme';
import { useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useShallow } from 'zustand/react/shallow';
import { useSettingsStore } from '../store/useSettingsStore';
import {
  layoutSlot,
  useUIStore,
  reconcileWorkspace,
  workspaceSettingsKey,
  WORKSPACE_LAYOUT_VERSION,
} from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { THEMES, DEFAULT_THEME_ID, ThemeProps } from '../utils/themes';
import { COPYABLE_ADJUSTMENT_KEYS, PasteMode, withAdjustmentLayout, withNewGroupKeys } from '../utils/adjustments';
import { setLocalUiScale } from '../utils/displayScale';
import { FilterCriteria, ImageFile, RawStatus, SupportedTypes, type FolderNode } from '../types/library';
import { Invokes } from '../types/invokes';
import { AppSettings, LibraryViewMode, Theme, ThumbnailSize, ThumbnailAspectRatio } from '../types/settings';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import type { i18n as I18n } from 'i18next';
import type { ExternalEditSession, OpenedFiles } from '../store/useProcessStore';
import { withoutSharpnessFilter } from '../utils/focusScores';
import { legacyFilterPills, mergeFilterPills, persistedFilterCriteria } from '../utils/rapidroom/legacyFilters';
import { useApplyClassicLook } from './rapidroom/useClassicLook';

const PERSISTED_PILL = /^-?(rating|type|edited|flag|label|color)\s*[:<>=]|^kw:none$/i;

interface PreloadedLibraryData {
  currentPath?: string;
  images?: Promise<ImageFile[]>;
  rootPaths?: string[];
  trees?: Promise<FolderNode[]>;
}

interface LaunchArguments {
  editSession?: ExternalEditSession;
  openWithFiles?: OpenedFiles;
}

interface UseAppInitializationProps {
  preloadedDataRef: React.RefObject<PreloadedLibraryData>;
  thumbnailSize: ThumbnailSize;
  setThumbnailSize: (size: ThumbnailSize) => void;
  thumbnailAspectRatio: ThumbnailAspectRatio;
  setThumbnailAspectRatio: (ratio: ThumbnailAspectRatio) => void;
  libraryViewMode: LibraryViewMode;
  setLibraryViewMode: (mode: LibraryViewMode) => void;
}

const getDefaultLanguage = (i18nInstance: I18n): string => {
  const browserLang = navigator.language || (navigator as Navigator & { userLanguage?: string }).userLanguage || 'en';
  const shortLang = browserLang.split('-')[0].toLowerCase();
  const supportedLanguages = Object.keys(i18nInstance.options.resources || {});
  const fallbackLng = i18nInstance.options.fallbackLng;
  const fallbackLang =
    typeof fallbackLng === 'string' ? fallbackLng : Array.isArray(fallbackLng) ? fallbackLng[0] : 'en';

  return supportedLanguages.includes(browserLang)
    ? browserLang
    : supportedLanguages.includes(shortLang)
      ? shortLang
      : fallbackLang;
};

export const useAppInitialization = ({
  preloadedDataRef,
  thumbnailSize,
  setThumbnailSize,
  thumbnailAspectRatio,
  setThumbnailAspectRatio,
  libraryViewMode,
  setLibraryViewMode,
}: UseAppInitializationProps) => {
  const isInitialMount = useRef(true);
  const { i18n } = useTranslation();

  const {
    appSettings,
    theme,
    osPlatform,
    setAppSettings,
    setTheme,
    setSupportedTypes,
    initPlatform,
    handleSettingsChange,
  } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      theme: state.theme,
      osPlatform: state.osPlatform,
      setAppSettings: state.setAppSettings,
      setTheme: state.setTheme,
      setSupportedTypes: state.setSupportedTypes,
      initPlatform: state.initPlatform,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );

  const { uiVisibility, collapsibleSectionsState, setUI } = useUIStore(
    useShallow((state) => ({
      uiVisibility: state.uiVisibility,
      collapsibleSectionsState: state.collapsibleSectionsState,
      setUI: state.setUI,
    })),
  );

  const workspaceProps = useUIStore(
    useShallow((state) => ({
      leftPanelWidth: state.leftPanelWidth,
      rightPanelWidth: state.rightPanelWidth,
      leftTopHeight: state.leftTopHeight,
      rightTopHeight: state.rightTopHeight,
      bottomDockHeight: state.bottomDockHeight,
      bottomPanelHeight: state.bottomPanelHeight,
      panelLayout: state.panelLayout,
      activePanels: state.activePanels,
      panelSwitcherPlacement: state.panelSwitcherPlacement,
      layoutVersion: WORKSPACE_LAYOUT_VERSION,
      filmstripColumns: state.filmstripColumns,
      filmstripShowFileInfo: state.filmstripShowFileInfo,
      ...(state.workspaceMode === 'video'
        ? {
            timelineHeight: state.timelineHeight,
            timelineCollapsed: state.timelineCollapsed,
            viewerWidth: state.viewerWidth,
            portraitSplit: state.portraitSplit,
          }
        : {}),
    })),
  );
  const workspaceMode = useUIStore((state) => state.workspaceMode);
  const videoLayout = useUIStore((state) => state.videoLayout);

  const {
    sortCriteria,
    filterCriteria,
    filterPills,
    currentFolderPath,
    expandedFolders,
    activeAlbumId,
    expandedAlbumGroups,
    setSortCriteria,
    setFilterCriteria,
    setLibrary,
  } = useLibraryStore(
    useShallow((state) => ({
      sortCriteria: state.sortCriteria,
      filterCriteria: state.filterCriteria,
      filterPills: state.searchCriteria.tags,
      currentFolderPath: state.currentFolderPath,
      expandedFolders: state.expandedFolders,
      activeAlbumId: state.activeAlbumId,
      expandedAlbumGroups: state.expandedAlbumGroups,
      setSortCriteria: state.setSortCriteria,
      setFilterCriteria: state.setFilterCriteria,
      setLibrary: state.setLibrary,
    })),
  );

  const { setEditor } = useEditorStore(
    useShallow((state) => ({
      setEditor: state.setEditor,
    })),
  );

  const isAndroid = osPlatform === 'android';
  const defaultThumbnailSize = isAndroid ? ThumbnailSize.Small : ThumbnailSize.Medium;
  const defaultLibraryViewMode = isAndroid ? LibraryViewMode.Recursive : LibraryViewMode.Flat;
  const prevImageCountsNeed = useRef<boolean | undefined>(undefined);

  useEffect(() => {
    initPlatform();
  }, [initPlatform]);

  useEffect(() => {
    invoke<SupportedTypes>(Invokes.GetSupportedFileTypes)
      .then((types) => setSupportedTypes(types))
      .catch((err) => console.error('Failed to load supported file types:', err));
  }, [setSupportedTypes]);

  useEffect(() => {
    Promise.all([
      invoke<AppSettings>(Invokes.LoadSettings),
      invoke<boolean>(Invokes.IsTetheringSupported).catch(() => false),
      invoke<boolean>(Invokes.IsTerminalSupported).catch(() => false),
    ])
      .then(async ([settings, isTetheringSupported, isTerminalSupported]) => {
        useSettingsStore.setState({ settingsWritable: true });
        if (
          !settings.copyPasteSettings ||
          !settings.copyPasteSettings.includedAdjustments ||
          settings.copyPasteSettings.includedAdjustments.length === 0
        ) {
          settings.copyPasteSettings = { mode: PasteMode.Merge, includedAdjustments: COPYABLE_ADJUSTMENT_KEYS };
        } else {
          settings.copyPasteSettings.includedAdjustments = withNewGroupKeys(
            settings.copyPasteSettings.includedAdjustments,
          );
        }

        if (!settings.language) {
          settings.language = getDefaultLanguage(i18n);
          handleSettingsChange(settings);
        }

        const savedRawStatus = settings?.filterCriteria?.rawStatus as string | undefined;
        let filterCriteria = settings.filterCriteria;
        if (savedRawStatus === 'groupVariants' || savedRawStatus === 'rawOverNonRaw') {
          const legacyPref = settings?.groupPreferredType === 'jpeg' ? 'jpeg' : 'raw';
          settings.grouping = legacyPref;
          filterCriteria = { ...filterCriteria, rawStatus: RawStatus.All };
          settings.filterCriteria = filterCriteria;
          handleSettingsChange(settings);
        }

        if (filterCriteria) {
          settings.libraryFilter = mergeFilterPills(settings.libraryFilter ?? [], legacyFilterPills(filterCriteria));
          const persisted = persistedFilterCriteria(filterCriteria);
          if (Object.keys(persisted).length > 0) settings.filterCriteria = persisted;
          else delete settings.filterCriteria;
          handleSettingsChange(settings);
        }

        const reconciledWorkspace = reconcileWorkspace(settings?.workspace, isTetheringSupported, isTerminalSupported);
        settings.workspace = reconciledWorkspace;

        setLocalUiScale(settings.uiScale);
        setAppSettings(settings);
        i18n.changeLanguage(settings.language);

        if (settings?.sortCriteria) setSortCriteria(settings.sortCriteria);

        if (settings.libraryFilter?.length)
          useLibraryStore.getState().setSearchCriteria({ tags: settings.libraryFilter });
        if (filterCriteria) {
          setFilterCriteria((prev: FilterCriteria) => ({
            ...prev,
            ...withoutSharpnessFilter(settings.filterCriteria ?? {}),
            ratingOperator: filterCriteria.ratingOperator ?? (filterCriteria.ratingExact ? 'eq' : 'gte'),
          }));
        }

        if (settings?.theme) setTheme(settings.theme);

        if (settings?.uiVisibility) {
          setUI((state) => ({ uiVisibility: { ...state.uiVisibility, ...settings.uiVisibility } }));
        }

        const openSections = settings.adjustmentLayout?.openSections;
        if (openSections) {
          setUI((state) => ({
            collapsibleSectionsState: { ...state.collapsibleSectionsState, ...openSections },
          }));
        }

        setUI({
          terminalSupported: isTerminalSupported,
          bottomDockHeight: reconciledWorkspace.bottomDockHeight,
          bottomPanelHeight: reconciledWorkspace.bottomPanelHeight ?? 144,
          leftPanelWidth: reconciledWorkspace.leftPanelWidth,
          rightPanelWidth: reconciledWorkspace.rightPanelWidth,
          videoLayout: settings?.videoLayout ?? 'landscape',
        });
        useUIStore.getState().loadWorkspaces({
          photo: reconciledWorkspace,
          video: settings?.videoWorkspace ? reconcileWorkspace(settings.videoWorkspace, false, 'video') : null,
          videoPortrait: settings?.videoPortraitWorkspace
            ? reconcileWorkspace(settings.videoPortraitWorkspace, false, 'video')
            : null,
        });

        if (settings?.isWaveformVisible !== undefined) setEditor({ isWaveformVisible: settings.isWaveformVisible });
        if (settings?.activeWaveformChannel) setEditor({ activeWaveformChannel: settings.activeWaveformChannel });
        if (typeof settings?.waveformHeight === 'number') setEditor({ waveformHeight: settings.waveformHeight });

        setLibraryViewMode(settings?.libraryViewMode ?? defaultLibraryViewMode);
        setThumbnailSize(settings?.thumbnailSize ?? defaultThumbnailSize);
        if (settings?.thumbnailAspectRatio) setThumbnailAspectRatio(settings.thumbnailAspectRatio);

        if (settings?.pinnedFolders && settings.pinnedFolders.length > 0) {
          try {
            const trees = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
              paths: settings.pinnedFolders,
              expandedFolders: settings.lastFolderState?.expandedFolders || [],
              showImageCounts: settings.enableFolderImageCounts || settings.folderTreeSort?.key === 'imageCount',
            });
            setLibrary({ pinnedFolderTrees: trees });
          } catch (err) {
            console.error('Failed to load pinned folder trees:', err);
          }
        }

        const rootFolders = settings.rootFolders?.length
          ? settings.rootFolders
          : settings.lastRootPath
            ? [settings.lastRootPath]
            : [];

        if (!isAndroid && rootFolders.length > 0) {
          const currentPath = settings.lastFolderState?.currentFolderPath || rootFolders[0];
          const isAlbum = currentPath.startsWith('Album: ');
          const command =
            settings.libraryViewMode === LibraryViewMode.Recursive
              ? Invokes.ListImagesRecursive
              : Invokes.ListImagesInDir;

          preloadedDataRef.current = {
            rootPaths: rootFolders,
            currentPath: currentPath,
            trees: invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
              paths: rootFolders,
              expandedFolders: settings.lastFolderState?.expandedFolders ?? rootFolders,
              showImageCounts: settings.enableFolderImageCounts || settings.folderTreeSort?.key === 'imageCount',
            }),
            images: isAlbum ? undefined : invoke<ImageFile[]>(command, { path: currentPath }),
          };
        }

        if (settings?.lastFolderState) {
          setLibrary({
            expandedFolders: new Set(settings.lastFolderState.expandedFolders || []),
            expandedAlbumGroups: new Set(settings.lastFolderState.expandedAlbumGroups || []),
          });
        }

        invoke<LaunchArguments>('frontend_ready')
          .then((launch) => {
            if (launch?.editSession) {
              useProcessStore.getState().setProcess({ externalEditSession: launch.editSession });
            } else if (launch?.openWithFiles) {
              useProcessStore.getState().setProcess({ filesToOpen: launch.openWithFiles });
            }
          })
          .catch((e) => console.error('Failed to notify backend of readiness:', e));
      })
      .catch((err) => {
        console.error('Failed to load settings:', err);
        useSettingsStore.setState({ settingsWritable: false });
        toast.error(i18n.t('settings.loadFailed', { error: String(err) }));
        setAppSettings({
          lastRootPath: null,
          theme: DEFAULT_THEME_ID as Theme,
          thumbnailSize: defaultThumbnailSize,
          libraryViewMode: defaultLibraryViewMode,
        });
      })
      .finally(() => {
        isInitialMount.current = false;
      });
  }, [
    isAndroid,
    setAppSettings,
    setTheme,
    setUI,
    defaultLibraryViewMode,
    defaultThumbnailSize,
    setSortCriteria,
    setFilterCriteria,
    setEditor,
    setLibrary,
    preloadedDataRef,
    setLibraryViewMode,
    setThumbnailSize,
    setThumbnailAspectRatio,
  ]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;

    const key = workspaceSettingsKey(layoutSlot(workspaceMode, videoLayout));
    const currentWorkspaceStr = JSON.stringify(appSettings[key] || {});
    const newWorkspaceStr = JSON.stringify(workspaceProps);

    if (currentWorkspaceStr !== newWorkspaceStr || (appSettings.videoLayout ?? 'landscape') !== videoLayout) {
      const timeoutId = setTimeout(() => {
        handleSettingsChange({ ...appSettings, [key]: workspaceProps, videoLayout });
      }, 500);

      return () => clearTimeout(timeoutId);
    }
  }, [workspaceProps, workspaceMode, videoLayout, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (JSON.stringify(appSettings.uiVisibility) !== JSON.stringify(uiVisibility)) {
      handleSettingsChange({ ...appSettings, uiVisibility });
    }
  }, [uiVisibility, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (JSON.stringify(appSettings.adjustmentLayout?.openSections) !== JSON.stringify(collapsibleSectionsState)) {
      handleSettingsChange(withAdjustmentLayout(appSettings, { openSections: collapsibleSectionsState }));
    }
  }, [collapsibleSectionsState, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (appSettings.thumbnailSize !== thumbnailSize) {
      handleSettingsChange({ ...appSettings, thumbnailSize });
    }
  }, [thumbnailSize, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (appSettings.thumbnailAspectRatio !== thumbnailAspectRatio) {
      handleSettingsChange({ ...appSettings, thumbnailAspectRatio });
    }
  }, [thumbnailAspectRatio, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (appSettings.libraryViewMode !== libraryViewMode) {
      handleSettingsChange({ ...appSettings, libraryViewMode });
    }
  }, [libraryViewMode, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (JSON.stringify(appSettings.sortCriteria) !== JSON.stringify(sortCriteria)) {
      handleSettingsChange({ ...appSettings, sortCriteria });
    }
  }, [sortCriteria, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    const persisted = persistedFilterCriteria(withoutSharpnessFilter(filterCriteria));
    if (JSON.stringify(appSettings.filterCriteria ?? {}) !== JSON.stringify(persisted)) {
      handleSettingsChange({
        ...appSettings,
        filterCriteria: Object.keys(persisted).length > 0 ? persisted : undefined,
      });
    }
  }, [filterCriteria, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (appSettings.language && appSettings.language !== i18n.language) {
      i18n.changeLanguage(appSettings.language);
    }
  }, [appSettings?.language, i18n.language]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    if (!currentFolderPath && !activeAlbumId) return;
    // A card is never restored as the last session: it would reopen without Card mode.
    if (useLibraryStore.getState().cardBrowseRoot) return;

    const currentExpanded = Array.from(expandedFolders);
    const currentExpandedAlbums = Array.from(expandedAlbumGroups);

    const prevFolderState = appSettings.lastFolderState || {
      currentFolderPath: null,
      expandedFolders: [],
      activeAlbumId: null,
      expandedAlbumGroups: [],
    };

    const pathChanged = prevFolderState.currentFolderPath !== currentFolderPath;
    const expandedChanged = JSON.stringify(prevFolderState.expandedFolders || []) !== JSON.stringify(currentExpanded);
    const albumChanged = prevFolderState.activeAlbumId !== activeAlbumId;
    const albumExpandedChanged =
      JSON.stringify(prevFolderState.expandedAlbumGroups || []) !== JSON.stringify(currentExpandedAlbums);

    if (pathChanged || expandedChanged || albumChanged || albumExpandedChanged) {
      handleSettingsChange({
        ...appSettings,
        lastFolderState: {
          currentFolderPath,
          expandedFolders: currentExpanded,
          activeAlbumId,
          expandedAlbumGroups: currentExpandedAlbums,
        },
      });
    }
  }, [currentFolderPath, expandedFolders, activeAlbumId, expandedAlbumGroups, appSettings, handleSettingsChange]);

  useEffect(() => {
    if (!appSettings) return;

    const needsImageCounts = Boolean(
      appSettings.enableFolderImageCounts || appSettings.folderTreeSort?.key === 'imageCount',
    );

    if (prevImageCountsNeed.current === undefined) {
      prevImageCountsNeed.current = needsImageCounts;
      return;
    }

    if (prevImageCountsNeed.current !== needsImageCounts) {
      prevImageCountsNeed.current = needsImageCounts;

      const rootFolders = appSettings.rootFolders?.length
        ? appSettings.rootFolders
        : appSettings.lastRootPath
          ? [appSettings.lastRootPath]
          : [];
      const pinnedFolders = appSettings.pinnedFolders || [];

      const currentExpanded = Array.from(useLibraryStore.getState().expandedFolders);

      setLibrary({ isTreeLoading: true });

      const promises: Promise<{ type: 'pinned' | 'root'; trees: FolderNode[] }>[] = [];

      if (pinnedFolders.length > 0) {
        promises.push(
          invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
            paths: pinnedFolders,
            expandedFolders: currentExpanded,
            showImageCounts: needsImageCounts,
          }).then((trees) => ({ type: 'pinned' as const, trees })),
        );
      }

      if (rootFolders.length > 0) {
        promises.push(
          invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
            paths: rootFolders,
            expandedFolders: currentExpanded,
            showImageCounts: needsImageCounts,
          }).then((trees) => ({ type: 'root' as const, trees })),
        );
      }

      Promise.all(promises)
        .then((results) => {
          useLibraryStore.getState().setLibrary((_state) => {
            const updates: { isTreeLoading: boolean; folderTrees?: FolderNode[]; pinnedFolderTrees?: FolderNode[] } = {
              isTreeLoading: false,
            };
            results.forEach((res) => {
              if (res.type === 'pinned') updates.pinnedFolderTrees = res.trees;
              if (res.type === 'root') updates.folderTrees = res.trees;
            });
            return updates;
          });
        })
        .catch((err) => {
          console.error('Failed to re-fetch trees for image counts:', err);
          setLibrary({ isTreeLoading: false });
        });
    }
  }, [appSettings?.enableFolderImageCounts, appSettings?.folderTreeSort?.key]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings) return;
    const kept = filterPills.filter((pill) => PERSISTED_PILL.test(pill));
    if (JSON.stringify(appSettings.libraryFilter ?? []) !== JSON.stringify(kept)) {
      handleSettingsChange({ ...appSettings, libraryFilter: kept });
    }
  }, [filterPills, appSettings, handleSettingsChange]);
  useApplyClassicLook();
  const resolvedTheme = useResolvedTheme(theme);

  useEffect(() => {
    const root = document.documentElement;
    const currentThemeId = resolvedTheme || DEFAULT_THEME_ID;

    const baseTheme =
      THEMES.find((t: ThemeProps) => t.id === currentThemeId) ||
      THEMES.find((t: ThemeProps) => t.id === DEFAULT_THEME_ID);
    if (!baseTheme) return;

    const finalCssVariables = baseTheme.cssVariables as Record<string, string>;

    Object.entries(finalCssVariables).forEach(([key, value]) => {
      root.style.setProperty(key, value as string);
    });

    const fontFamily = appSettings?.fontFamily || 'poppins';
    const fontStack =
      fontFamily === 'system'
        ? '-apple-system, BlinkMacSystemFont, system-ui, sans-serif'
        : "'Poppins', system-ui, sans-serif";
    root.style.setProperty('--font-family', fontStack);
  }, [resolvedTheme, appSettings?.fontFamily]);
};
