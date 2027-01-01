import { X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Mask, type MaskParameters, type SubMask } from '../../types/masks';
import { TextColors, TextVariants } from '../../types/typography';
import { FULL_BRIGHTNESS } from '../../utils/rapidroom/rangeMask';
import { DepthRangePicker } from '../adjustments/DepthRangePicker';
import Text from '../ui/Text';

const BRIGHTNESS = 'linear-gradient(to right, #000 0%, #777 50%, #fff 100%)';

/** The brightness bar of a luminance mask, or the samples of a colour mask. */
export default function RangeMaskControls({
  subMask,
  onChange,
  onRemoveSample,
  onDragStateChange,
}: {
  subMask: SubMask;
  onChange: (changes: Partial<MaskParameters>) => void;
  onRemoveSample: (index: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
}) {
  const { t } = useTranslation();
  const parameters: MaskParameters = subMask.parameters ?? {};

  if (subMask.type === Mask.Luminance) {
    const range = { ...FULL_BRIGHTNESS, ...parameters };
    return (
      <>
        <DepthRangePicker
          minDepth={range.minLuminance}
          maxDepth={range.maxLuminance}
          minFade={range.minFade}
          maxFade={range.maxFade}
          defaultMinDepth={0}
          defaultMaxDepth={100}
          defaultMinFade={0}
          defaultMaxFade={0}
          scale={{
            title: t('editor.masks.range.brightness'),
            low: t('editor.masks.range.dark'),
            high: t('editor.masks.range.bright'),
            background: BRIGHTNESS,
          }}
          onChange={({ minDepth, maxDepth, minFade, maxFade }) =>
            onChange({ minLuminance: minDepth, maxLuminance: maxDepth, minFade, maxFade })
          }
          onDragStateChange={onDragStateChange}
        />
        <Text variant={TextVariants.small} color={TextColors.secondary} className="leading-relaxed">
          {t('editor.masks.range.brightnessHint')}
        </Text>
      </>
    );
  }

  const samples = parameters.samples ?? [];
  return (
    <>
      {samples.length > 0 && (
        <div className="flex flex-wrap items-center gap-2">
          {samples.map(({ reference }, index) => (
            <button
              key={index}
              type="button"
              className="group relative w-7 h-7 rounded-full border border-border-color flex items-center justify-center"
              style={{ backgroundColor: reference ? `rgb(${reference.map(Math.round).join(' ')})` : undefined }}
              onClick={() => onRemoveSample(index)}
              aria-label={t('editor.masks.range.removeSample', { number: index + 1 })}
              data-tooltip={t('editor.masks.range.removeSample', { number: index + 1 })}
            >
              <X
                size={14}
                className="text-white drop-shadow-[0_0_2px_#000] opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100"
              />
            </button>
          ))}
        </div>
      )}
      <Text variant={TextVariants.small} color={TextColors.secondary} className="leading-relaxed">
        {t('editor.masks.range.colorHint')}
      </Text>
    </>
  );
}
