import { useEffect, useState } from 'react';
import { Info } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../../../store/useEditorStore';
import { TextVariants } from '../../../../types/typography';
import type { Adjustments } from '../../../../utils/adjustments';
import { FULL_STRENGTH as FULL, findMaxStrength, keepChosenStrength } from '../../../../utils/rapidroom/guidedStrength';
import Slider from '../../../ui/Slider';
import Text from '../../../ui/Text';

type Guided = NonNullable<Adjustments['guidedPerspective']>;

// Perspective Strength has something to scale once two guides of one direction converge.
const canLean = (guided: Guided | undefined): guided is Guided =>
  !!guided?.enabled &&
  (['vertical', 'horizontal'] as const).some((type) => guided.lines.filter((line) => line.type === type).length === 2);

/** The highest strength these guides allow: null for none at all, `FULL` until it is known. */
const useMaxStrength = (lines: Guided['lines'] | null) => {
  const width = useEditorStore((s) => s.selectedImage?.width ?? 0);
  const height = useEditorStore((s) => s.selectedImage?.height ?? 0);
  const [found, setFound] = useState<{ lines: Guided['lines']; max: number | null } | null>(null);
  useEffect(() => {
    if (!lines || !width || !height) return;
    let isCurrent = true;
    findMaxStrength(lines, width, height)
      .then((max) => isCurrent && setFound({ lines, max }))
      .catch(console.error);
    return () => {
      isCurrent = false;
    };
  }, [lines, width, height]);
  return found && found.lines === lines ? found.max : FULL;
};

interface PerspectiveStrengthProps {
  guided: Adjustments['guidedPerspective'];
  setAdjustments(update: (prev: Adjustments) => Adjustments): void;
}

export default function PerspectiveStrength({ guided, setAdjustments }: PerspectiveStrengthProps) {
  const { t } = useTranslation();
  const isShown = canLean(guided);
  const max = useMaxStrength(isShown ? guided.lines : null);
  if (!isShown) return null;

  const strength = guided.strength ?? FULL;
  const limit = max ?? FULL;
  return (
    <>
      <Slider
        resetKey="guidedPerspective.strength"
        data-adjustment-key="guidedPerspective"
        label={t('editor.guided.strength')}
        step={1}
        value={strength}
        min={0}
        // An edit above the limit keeps its picture, uncorrected, and its value until the slider is moved.
        max={strength > limit ? FULL : limit}
        defaultValue={limit}
        disabled={max === null}
        onChange={(e) => {
          const next = Math.min(Number(e.target.value), limit);
          keepChosenStrength();
          setAdjustments((prev) => ({ ...prev, guidedPerspective: { ...prev.guidedPerspective!, strength: next } }));
        }}
      />
      {max !== FULL && (
        <Text as="div" variant={TextVariants.small} className="flex items-start gap-2">
          <Info size={14} className="shrink-0 mt-0.5" />
          <span>{max === null ? t('editor.guided.strengthNone') : t('editor.guided.strengthLimit', { max })}</span>
        </Text>
      )}
    </>
  );
}
