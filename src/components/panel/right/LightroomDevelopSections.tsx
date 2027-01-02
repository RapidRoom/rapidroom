import { useTranslation } from 'react-i18next';
import { ChevronDown } from 'lucide-react';
import { useRef, type ReactNode } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { canvasToolState, useEditorStore } from '../../../store/useEditorStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { useEditorActions } from '../../../hooks/useEditorActions';
import { Panel } from '../../../types/ui';
import type { AppSettings } from '../../../types/settings';
import {
  ADJUSTMENT_SECTION_TOOLS,
  DisplayMode,
  getActiveTools,
  isToolActive,
  setToolActive,
  toggleToolActive,
} from '../../../utils/adjustments';
import Basic from '../../adjustments/Basic';
import CameraProfileRow from '../../rapidroom/CameraProfileRow';
import { usePhotoCameraProfile } from '../../../store/useCameraProfiles';
import AdjustmentSection from '../../adjustments/AdjustmentSection';
import CropPanel from './CropPanel';
import CollapsibleSection from '../../ui/CollapsibleSection';
import Waveform from '../editor/Waveform';
import ClassicHistogram from '../../rapidroom/classic/ClassicHistogram';
import Slider from '../../ui/Slider';
import VisibilityToggle from '../../ui/VisibilityToggle';
import SectionResetButton from '../../rapidroom/SectionResetButton';
import { CLASSIC_SECTION_KEYS } from '../../../utils/rapidroom/sectionReset';
import { resetAdjustmentKeys } from '../../../utils/rapidroom/sectionResetAction';

// The tools each Lightroom section switches on and off. They are the same engine tools
// the standard panel toggles, so both layouts show the same enable state for a photo.
const sectionTools: Record<string, string[]> = {
  basic: ['basic'],
  curve: ['curves'],
  mixer: ['colorMixer'],
  grading: ['colorGrading'],
  detail: ['sharpening', 'noiseReduction'],
  effects: ['effects'],
  calibration: ['colorCalibration'],
};
const sectionIds = ['basic', 'curve', 'mixer', 'grading', 'detail', 'lens', 'transform', 'effects', 'calibration'];

// Filter the existing widgets without changing the saved custom tool layout.
function tools(settings: AppSettings | null, allowed: string[]): AppSettings | null {
  if (!settings) return null;
  return {
    ...settings,
    adjustmentLayout: {
      ...settings.adjustmentLayout,
      hiddenTools: Object.values(ADJUSTMENT_SECTION_TOOLS)
        .flat()
        .map((tool) => tool.id)
        .filter((id) => !allowed.includes(id)),
    },
  };
}

export default function LightroomDevelopSections() {
  const { t } = useTranslation();
  const { adjustments, histogram, compareView, setEditor, isWbPickerActive, selectedImage } = useEditorStore(
    useShallow((s) => ({
      adjustments: s.adjustments,
      histogram: s.histogram,
      compareView: s.compareView,
      setEditor: s.setEditor,
      isWbPickerActive: s.isWbPickerActive && s.wbPickerMaskId === null,
      selectedImage: s.selectedImage,
    })),
  );
  const { appSettings, theme } = useSettingsStore(useShallow((s) => ({ appSettings: s.appSettings, theme: s.theme })));
  const { setUI, collapsibleSectionsState, setPanel } = useUIStore(
    useShallow((s) => ({
      setUI: s.setUI,
      collapsibleSectionsState: s.collapsibleSectionsState,
      setPanel: s.setPanel,
    })),
  );
  const { setAdjustments, handleLutSelect, toggleBeforeAfter } = useEditorActions();
  const onDragStateChange = (dragging: boolean) => setEditor({ isSliderDragging: dragging });
  const toggleWbPicker = () => setEditor(canvasToolState({ isWbPickerActive: !isWbPickerActive }));
  const configuredToneMapper = appSettings?.tonemapperOverrideEnabled
    ? selectedImage?.isRaw
      ? (appSettings.defaultRawTonemapper ?? 'agx')
      : (appSettings.defaultNonRawTonemapper ?? 'basic')
    : adjustments.toneMapper;
  const effectiveToneMapper = configuredToneMapper === 'agx' ? 'agx' : 'basic';
  const { showProfile, profileCamera, hasProfile } = usePhotoCameraProfile(adjustments, {
    isRaw: selectedImage?.isRaw,
    hasCameraMatch: selectedImage?.hasCameraMatch,
    cameraId: selectedImage?.cameraId,
  });
  const shared = { adjustments, setAdjustments, onDragStateChange };
  const colorSaturation = useRef(adjustments.saturation === -100 ? 0 : adjustments.saturation);
  if (adjustments.saturation !== -100) colorSaturation.current = adjustments.saturation;
  const activeTools = getActiveTools(adjustments);
  const toggleTool = (id: string) =>
    setAdjustments((previous) => ({ ...previous, activeTools: toggleToolActive(getActiveTools(previous), id) }));
  const toggleTools = (ids: string[]) =>
    setAdjustments((previous) => {
      const current = getActiveTools(previous);
      const on = ids.some((id) => isToolActive(current, id));
      return { ...previous, activeTools: ids.reduce((tools, id) => setToolActive(tools, id, !on), current) };
    });
  // The standard sections, limited to the tools this Lightroom group shows. They keep
  // their own per-tool enable switches.
  const part = (sectionName: 'color' | 'details' | 'basic' | 'curves' | 'effects', allowed: string[]) => (
    <AdjustmentSection
      sectionName={sectionName}
      activeTools={activeTools}
      onToggleTool={toggleTool}
      adjustments={adjustments}
      setAdjustments={setAdjustments}
      theme={theme}
      handleLutSelect={handleLutSelect}
      appSettings={tools(appSettings, allowed)}
      asShotWhiteBalance={selectedImage?.asShotWhiteBalance}
      isWbPickerActive={isWbPickerActive}
      toggleWbPicker={toggleWbPicker}
      onDragStateChange={onDragStateChange}
    />
  );
  const gated = (toolId: string, title: string, content: ReactNode) => {
    const on = isToolActive(activeTools, toolId);
    return (
      <div data-engine-tool={toolId}>
        <div className="flex items-center justify-between text-xs mb-2">
          <span>{title}</span>
          <VisibilityToggle isVisible={on} onToggle={() => toggleTool(toolId)} />
        </div>
        <div className={!on ? 'opacity-30 pointer-events-none' : undefined}>{content}</div>
      </div>
    );
  };
  const section = (id: string, title: string, content: ReactNode) => {
    const key = `lightroom_${id}`;
    const states = collapsibleSectionsState;
    const toolIds = sectionTools[id];
    return (
      <CollapsibleSection
        key={key}
        title={title}
        actions={
          CLASSIC_SECTION_KEYS[id] && (
            <SectionResetButton
              keys={CLASSIC_SECTION_KEYS[id]}
              section={title}
              onReset={() =>
                resetAdjustmentKeys({
                  keys: CLASSIC_SECTION_KEYS[id],
                  setAdjustments,
                  label: t('editor.adjustments.actions.resetSectionSettings', { section: title }),
                })
              }
            />
          )
        }
        isOpen={states[key] ?? id === 'basic'}
        isContentVisible={!toolIds || toolIds.some((toolId) => isToolActive(activeTools, toolId))}
        canToggleVisibility={!!toolIds}
        onToggleVisibility={() => toolIds && toggleTools(toolIds)}
        compact
        onToggle={() =>
          setUI((s) => ({
            collapsibleSectionsState: {
              ...s.collapsibleSectionsState,
              ...(appSettings?.enableFocusMode
                ? Object.fromEntries(
                    [...Object.keys(s.collapsibleSectionsState), ...sectionIds.map((id) => `lightroom_${id}`)].map(
                      (k) => [k, false],
                    ),
                  )
                : s.collapsibleSectionsState),
              [key]: !(states[key] ?? id === 'basic'),
            },
          }))
        }
      >
        {content}
      </CollapsibleSection>
    );
  };
  const toggleClipping = () => setAdjustments((previous) => ({ ...previous, showClipping: !previous.showClipping }));
  return (
    <>
      <ClassicHistogram showClipping={adjustments.showClipping} onToggleClipping={toggleClipping}>
        <div className="h-24 shrink-0" aria-label={t('ui.waveform.tooltips.histogram')}>
          <Waveform
            histogramOnly
            hasWaveform={false}
            hasHistogram={!!histogram?.red}
            displayMode={DisplayMode.Histogram}
            setDisplayMode={() => {}}
            theme={theme}
            showClipping={adjustments.showClipping}
            onToggleClipping={toggleClipping}
          />
        </div>
      </ClassicHistogram>
      <div
        role="toolbar"
        aria-label={t('lightroomWorkspace.tools')}
        className="flex flex-wrap gap-2 border-b border-surface pb-2"
      >
        <button onClick={() => setPanel(Panel.Crop)} className="flex-1 rounded bg-surface py-2">
          {t('lightroomWorkspace.crop')}
        </button>
        <button onClick={() => setPanel(Panel.Ai)} className="flex-1 rounded bg-surface py-2">
          {t('lightroomWorkspace.healing')}
        </button>
        <button onClick={() => setPanel(Panel.Masks)} className="flex-1 rounded bg-surface py-2">
          {t('lightroomWorkspace.masks')}
        </button>
        <button
          aria-pressed={compareView === 'sideBySide'}
          onClick={toggleBeforeAfter}
          className="flex-1 rounded bg-surface py-2"
        >
          {t('lightroomWorkspace.beforeAfter')}
        </button>
      </div>
      {section(
        'basic',
        t('lightroomWorkspace.basic'),
        <>
          {showProfile && (
            <CameraProfileRow {...shared} hasCameraMatch={!!selectedImage?.hasCameraMatch} cameraId={profileCamera} />
          )}
          {/* A line each where both do not fit. No min-w-0: a column stays as wide as its longest word. */}
          <div className="flex flex-wrap items-end gap-2 mb-3">
            <label className="grow basis-22">
              {t('adjustments.basic.toneMapper')}
              <span
                className="relative block"
                data-tooltip={
                  hasProfile
                    ? t('adjustments.basic.profile.toneMapperDesc')
                    : t(`adjustments.basic.mappers.${effectiveToneMapper}Desc`)
                }
              >
                <select
                  aria-label={t('adjustments.basic.toneMapper')}
                  className="w-full appearance-none rounded border border-border-color bg-surface p-1 pr-5 text-text-primary disabled:pointer-events-none disabled:opacity-50"
                  disabled={appSettings?.tonemapperOverrideEnabled || hasProfile}
                  value={effectiveToneMapper}
                  onChange={(event) =>
                    setAdjustments((previous) => ({ ...previous, toneMapper: event.target.value as 'basic' | 'agx' }))
                  }
                >
                  <option value="basic">{t('adjustments.basic.mappers.basic')}</option>
                  <option value="agx">{t('adjustments.basic.mappers.agx')}</option>
                </select>
                <ChevronDown
                  aria-hidden="true"
                  size={14}
                  className="pointer-events-none absolute right-1 top-1/2 -translate-y-1/2"
                />
              </span>
            </label>
            <label className="grow basis-22">
              {t('lightroomWorkspace.treatment')}
              <span className="relative block">
                <select
                  aria-label={t('lightroomWorkspace.treatment')}
                  className="w-full appearance-none rounded border border-border-color bg-surface p-1 pr-5 text-text-primary"
                  disabled={!isToolActive(activeTools, 'colorPresence')}
                  value={adjustments.saturation === -100 ? 'bw' : 'color'}
                  onChange={(event) =>
                    setAdjustments((previous) => ({
                      ...previous,
                      saturation: event.target.value === 'bw' ? -100 : colorSaturation.current,
                    }))
                  }
                >
                  <option value="color">{t('lightroomWorkspace.color')}</option>
                  <option value="bw">{t('lightroomWorkspace.bw')}</option>
                </select>
                <ChevronDown
                  aria-hidden="true"
                  size={14}
                  className="pointer-events-none absolute right-1 top-1/2 -translate-y-1/2"
                />
              </span>
            </label>
          </div>
          {part('color', ['whiteBalance'])}
          <Basic
            {...shared}
            includeBrightness={false}
            includeProfile={false}
            isRaw={selectedImage?.isRaw}
            hasCameraMatch={selectedImage?.hasCameraMatch}
            cameraId={selectedImage?.cameraId}
            appSettings={{ ...appSettings, tonemapperOverrideEnabled: true } as AppSettings}
          />
          {gated(
            'presence',
            t('lightroomWorkspace.presence'),
            <div className="mt-3" aria-label={t('lightroomWorkspace.presence')}>
              {(['structure', 'clarity', 'dehaze'] as const).map((key) => (
                <Slider
                  key={key}
                  resetKey={key}
                  label={
                    key === 'structure'
                      ? t('lightroomWorkspace.texture')
                      : key === 'clarity'
                        ? t('lightroomWorkspace.clarity')
                        : t('lightroomWorkspace.dehaze')
                  }
                  value={adjustments[key]}
                  min={-100}
                  max={100}
                  step={1}
                  onChange={(event: React.ChangeEvent<HTMLInputElement>) =>
                    setAdjustments((previous) => ({ ...previous, [key]: Number(event.target.value) }))
                  }
                  onDragStateChange={onDragStateChange}
                />
              ))}
            </div>,
          )}
          {part('color', ['colorPresence'])}
          <details className="mt-3">
            <summary className="cursor-pointer text-xs text-text-secondary">{t('lightroomWorkspace.extra')}</summary>
            <Slider
              resetKey="brightness"
              label={t('adjustments.basic.brightness')}
              value={adjustments.brightness}
              min={-5}
              max={5}
              step={0.01}
              onChange={(event) =>
                setAdjustments((previous) => ({ ...previous, brightness: Number(event.target.value) }))
              }
              onDragStateChange={onDragStateChange}
            />
          </details>
        </>,
      )}
      {section('curve', t('lightroomWorkspace.curve'), part('curves', []))}
      {section('mixer', t('lightroomWorkspace.mixer'), part('color', ['colorMixer']))}
      {section('grading', t('lightroomWorkspace.grading'), part('color', ['colorGrading']))}
      {section('detail', t('lightroomWorkspace.detail'), part('details', ['sharpening', 'noiseReduction']))}
      {section(
        'lens',
        t('lightroomWorkspace.lens'),
        <>
          <CropPanel section="lens" />
          {part('details', ['chromaticAberration'])}
        </>,
      )}
      {section('transform', t('lightroomWorkspace.transform'), <CropPanel section="transform" />)}
      {section(
        'effects',
        t('lightroomWorkspace.effects'),
        part(
          'effects',
          ADJUSTMENT_SECTION_TOOLS.effects.map((tool) => tool.id),
        ),
      )}
      {section(
        'calibration',
        t('lightroomWorkspace.calibration'),
        <>
          <p className="text-xs text-text-secondary mb-2">{t('lightroomWorkspace.calibrationInfo')}</p>
          {part('color', ['colorCalibration'])}
        </>,
      )}
    </>
  );
}
