import { Minus, Plus, SquareMousePointer } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { ToolType } from '../../../../types/masks';
import { useEditorStore } from '../../../../store/useEditorStore';
import { TextColors, TextVariants } from '../../../../types/typography';
import { MAX_BRUSH_SIZE } from '../../../../utils/maskUtils';
import { useVideoKind } from '../../../../store/videoIntegration';
import { useObjectStrokes } from '../../../../utils/rapidroom/objectStrokes';
import SegmentedControl from '../../../ui/SegmentedControl';
import Slider from '../../../ui/Slider';
import Text from '../../../ui/Text';

const HINTS = {
  select: 'editor.masks.object.selectHint',
  add: 'editor.masks.object.addHint',
  subtract: 'editor.masks.object.subtractHint',
} as const;

/** Selects an object by a click or a box, or corrects the selection with strokes. */
export default function ObjectMaskTools({ onDragStateChange }: { onDragStateChange?(isDragging: boolean): void }) {
  const { t } = useTranslation();
  const tool = useObjectStrokes((state) => state.tool);
  const isPhoto = useVideoKind() === 'none';
  const { brushSettings, setEditor } = useEditorStore(
    useShallow((state) => ({ brushSettings: state.brushSettings, setEditor: state.setEditor })),
  );
  const brush = brushSettings ?? { size: 100, feather: 50, tool: ToolType.Brush };

  // The mask of a clip is followed from frame to frame by its box, which has no place for strokes.
  if (!isPhoto) return null;
  return (
    <>
      <SegmentedControl
        iconOnly
        options={[
          { id: 'select', label: t('editor.masks.object.select'), icon: SquareMousePointer },
          { id: 'add', label: t('editor.masks.object.add'), icon: Plus },
          { id: 'subtract', label: t('editor.masks.object.subtract'), icon: Minus },
        ]}
        value={tool}
        onChange={(next) => useObjectStrokes.setState({ tool: next })}
      />
      <Text variant={TextVariants.small} color={TextColors.secondary} className="leading-relaxed">
        {t(HINTS[tool])}
      </Text>
      {tool !== 'select' && (
        <Slider
          defaultValue={100}
          label={t('editor.masks.brush.size')}
          max={MAX_BRUSH_SIZE}
          min={1}
          onChange={(e) => setEditor({ brushSettings: { ...brush, size: Number(e.target.value) } })}
          step={1}
          value={brush.size}
          fillOrigin="min"
          onDragStateChange={onDragStateChange}
        />
      )}
    </>
  );
}
