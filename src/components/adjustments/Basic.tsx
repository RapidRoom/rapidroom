import SegmentedControl from '../ui/SegmentedControl';
import Slider from '../ui/Slider';
import { Adjustments, BasicAdjustment } from '../../utils/adjustments';
import { useState, useMemo, memo } from 'react';
import { useTranslation } from 'react-i18next';
import { AppSettings } from '../../types/settings';
import { areSectionPropsEqual } from '../../utils/adjustments';
import { InfluenceTarget, TONE_INFLUENCE } from '../../utils/rapidroom/influencePreview';
import {
  ClippingPreviewSlider,
  ClippingPreviewTarget,
  clippingTargetForSlider,
} from '../../utils/rapidroom/clippingPreview';
import CameraProfileRow from '../rapidroom/CameraProfileRow';
import { findCameraProfile, useCameraProfiles } from '../../store/useCameraProfiles';

interface BasicAdjustmentsProps {
  adjustments: Adjustments;
  setAdjustments(adjustments: Partial<Adjustments> | ((prev: Adjustments) => Adjustments)): void;
  isForMask?: boolean;
  isRaw?: boolean;
  hasCameraMatch?: boolean;
  cameraId?: string | null;
  onDragStateChange?: (isDragging: boolean) => void;
  appSettings?: AppSettings;
  includeBrightness?: boolean;
}

interface ToneMapperSwitchProps {
  selectedMapper: string;
  onMapperChange: (mapper: string) => void;
  exposureValue: number;
  onExposureChange: (value: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
  exposureClippingPreview?: ClippingPreviewTarget;
  /** A camera profile has its own tone curve, so the choice has no effect. */
  hasProfile?: boolean;
}

const ToneMapperSwitch = ({
  selectedMapper,
  onMapperChange,
  exposureValue,
  onExposureChange,
  onDragStateChange,
  exposureClippingPreview,
  hasProfile = false,
}: ToneMapperSwitchProps) => {
  const { t } = useTranslation();
  const [isLabelHovered, setIsLabelHovered] = useState(false);

  const toneMapperOptions = useMemo(
    () => [
      {
        id: 'basic',
        label: t('adjustments.basic.mappers.basic'),
        tooltip: t('adjustments.basic.mappers.basicDesc'),
      },
      {
        id: 'agx',
        label: t('adjustments.basic.mappers.agx'),
        tooltip: t('adjustments.basic.mappers.agxDesc'),
      },
    ],
    [t],
  );

  const handleReset = () => {
    onMapperChange('basic');
    onExposureChange(0);
  };

  return (
    <div className="group mb-3">
      <div className="flex h-5 justify-between items-center mb-2">
        <div
          className="grid cursor-pointer"
          onClick={handleReset}
          onDoubleClick={handleReset}
          onMouseEnter={() => setIsLabelHovered(true)}
          onMouseLeave={() => setIsLabelHovered(false)}
        >
          <span
            aria-hidden={isLabelHovered}
            className={`col-start-1 row-start-1 text-sm font-medium text-text-secondary select-none transition-opacity duration-200 ease-in-out ${
              isLabelHovered ? 'opacity-0' : 'opacity-100'
            }`}
          >
            {t('adjustments.basic.toneMapper')}
          </span>
          <span
            aria-hidden={!isLabelHovered}
            className={`col-start-1 row-start-1 text-sm font-medium text-text-primary select-none transition-opacity duration-200 ease-in-out pointer-events-none ${
              isLabelHovered ? 'opacity-100' : 'opacity-0'
            }`}
          >
            {t('adjustments.basic.reset')}
          </span>
        </div>
      </div>
      <div className="w-full p-2 pb-1 bg-card-active rounded-md">
        <div data-tooltip={hasProfile ? t('adjustments.basic.profile.toneMapperDesc') : undefined}>
          <SegmentedControl
            variant="embedded"
            options={toneMapperOptions}
            value={selectedMapper}
            onChange={onMapperChange}
            disabled={hasProfile}
          />
        </div>
        <div className="mt-2.5 px-1">
          <Slider
            data-adjustment-key="exposure"
            label={t('adjustments.basic.exposure')}
            max={5}
            min={-5}
            onChange={(e) => onExposureChange(parseFloat(String(e.target.value)))}
            speedEditId={BasicAdjustment.Exposure}
            step={0.01}
            resetKey="exposure"
            value={exposureValue}
            trackClassName="bg-surface"
            onDragStateChange={onDragStateChange}
            clippingPreview={exposureClippingPreview}
          />
        </div>
      </div>
    </div>
  );
};

function BasicAdjustments({
  adjustments,
  setAdjustments,
  isForMask = false,
  isRaw = false,
  hasCameraMatch = false,
  cameraId,
  onDragStateChange,
  appSettings,
  includeBrightness = true,
}: BasicAdjustmentsProps) {
  const { t } = useTranslation();

  const handleAdjustmentChange = (key: BasicAdjustment, value: string | number) => {
    const numericValue = parseFloat(String(value));
    setAdjustments((prev: Adjustments) => ({ ...prev, [key]: numericValue }));
  };

  const handleToneMapperChange = (mapper: string) => {
    setAdjustments((prev: Adjustments) => ({
      ...prev,
      toneMapper: mapper as 'basic' | 'agx',
    }));
  };

  const hideTonemapper = isForMask || appSettings?.tonemapperOverrideEnabled;
  const toneInfluence = useMemo(() => {
    if (isForMask) return {} as Partial<Record<keyof typeof TONE_INFLUENCE, InfluenceTarget>>;
    return Object.fromEntries(
      (Object.keys(TONE_INFLUENCE) as Array<keyof typeof TONE_INFLUENCE>).map((key) => [
        key,
        { kind: 'tone' as const, index: TONE_INFLUENCE[key], label: t(`adjustments.basic.${key}`) },
      ]),
    ) as Partial<Record<keyof typeof TONE_INFLUENCE, InfluenceTarget>>;
  }, [isForMask, t]);

  const clippingPreview = useMemo(() => {
    const sliders: ClippingPreviewSlider[] = ['exposure', 'highlights', 'whites', 'shadows', 'blacks'];
    return Object.fromEntries(
      sliders.map((key) => [key, clippingTargetForSlider(key, t(`adjustments.basic.${key}`))]),
    ) as Record<ClippingPreviewSlider, ClippingPreviewTarget>;
  }, [t]);

  // Every raw, so that a merged one, which can use no profile, can say so.
  const showProfile = !isForMask && (isRaw || hasCameraMatch || !!cameraId);
  // A converted negative is not rendered as a raw (effective_is_raw in negative_conversion.rs).
  const profileCamera = adjustments.negativeConversionEnabled ? null : cameraId;
  const hasProfile = useCameraProfiles(
    (state) => showProfile && !!findCameraProfile(state.entries, adjustments.cameraProfile, profileCamera),
  );

  return (
    <div>
      {showProfile && (
        <CameraProfileRow
          adjustments={adjustments}
          setAdjustments={setAdjustments}
          hasCameraMatch={hasCameraMatch}
          cameraId={profileCamera}
          onDragStateChange={onDragStateChange}
        />
      )}
      {hideTonemapper ? (
        <Slider
          resetKey="exposure"
          label={t('adjustments.basic.exposure')}
          max={5}
          min={-5}
          onChange={(e) => handleAdjustmentChange(BasicAdjustment.Exposure, e.target.value)}
          speedEditId={BasicAdjustment.Exposure}
          step={0.01}
          value={adjustments.exposure}
          onDragStateChange={onDragStateChange}
          clippingPreview={clippingPreview.exposure}
        />
      ) : (
        <ToneMapperSwitch
          selectedMapper={adjustments.toneMapper || 'agx'}
          onMapperChange={handleToneMapperChange}
          exposureValue={adjustments.exposure}
          onExposureChange={(value) => handleAdjustmentChange(BasicAdjustment.Exposure, value)}
          onDragStateChange={onDragStateChange}
          exposureClippingPreview={clippingPreview.exposure}
          hasProfile={hasProfile}
        />
      )}
      <Slider
        resetKey="contrast"
        label={t('adjustments.basic.contrast')}
        max={100}
        min={-100}
        onChange={(e) => handleAdjustmentChange(BasicAdjustment.Contrast, e.target.value)}
        speedEditId={BasicAdjustment.Contrast}
        step={1}
        value={adjustments.contrast}
        onDragStateChange={onDragStateChange}
      />
      <Slider
        resetKey="highlights"
        label={t('adjustments.basic.highlights')}
        max={100}
        min={-100}
        onChange={(e) => handleAdjustmentChange(BasicAdjustment.Highlights, e.target.value)}
        speedEditId={BasicAdjustment.Highlights}
        step={1}
        value={adjustments.highlights}
        onDragStateChange={onDragStateChange}
        influence={toneInfluence.highlights}
        clippingPreview={clippingPreview.highlights}
      />
      <Slider
        resetKey="shadows"
        label={t('adjustments.basic.shadows')}
        max={100}
        min={-100}
        onChange={(e) => handleAdjustmentChange(BasicAdjustment.Shadows, e.target.value)}
        speedEditId={BasicAdjustment.Shadows}
        step={1}
        value={adjustments.shadows}
        onDragStateChange={onDragStateChange}
        influence={toneInfluence.shadows}
        clippingPreview={clippingPreview.shadows}
      />
      <Slider
        resetKey="whites"
        label={t('adjustments.basic.whites')}
        max={100}
        min={-100}
        onChange={(e) => handleAdjustmentChange(BasicAdjustment.Whites, e.target.value)}
        speedEditId={BasicAdjustment.Whites}
        step={1}
        value={adjustments.whites}
        onDragStateChange={onDragStateChange}
        influence={toneInfluence.whites}
        clippingPreview={clippingPreview.whites}
      />
      <Slider
        resetKey="blacks"
        label={t('adjustments.basic.blacks')}
        max={100}
        min={-100}
        onChange={(e) => handleAdjustmentChange(BasicAdjustment.Blacks, e.target.value)}
        speedEditId={BasicAdjustment.Blacks}
        step={1}
        value={adjustments.blacks}
        onDragStateChange={onDragStateChange}
        influence={toneInfluence.blacks}
        clippingPreview={clippingPreview.blacks}
      />
      {includeBrightness && (
        <Slider
          resetKey="brightness"
          label={t('adjustments.basic.brightness')}
          max={5}
          min={-5}
          onChange={(e) => handleAdjustmentChange(BasicAdjustment.Brightness, e.target.value)}
          speedEditId={BasicAdjustment.Brightness}
          step={0.01}
          value={adjustments.brightness}
          onDragStateChange={onDragStateChange}
        />
      )}
    </div>
  );
}

export default memo(BasicAdjustments, areSectionPropsEqual('basic'));
