import { useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import { Pipette } from 'lucide-react';
import { canvasToolState, useEditorStore } from '../../store/useEditorStore';
import { TextVariants } from '../../types/typography';
import { HeaderToggleButton } from '../adjustments/Color';
import Text from '../ui/Text';

export default function DefringeHeader() {
  const { t } = useTranslation();
  const isActive = useEditorStore((state) => state.isDefringePickerActive);
  const isMonochrome = useEditorStore((state) => !!state.adjustments.monochromeEnabled);
  const setEditor = useEditorStore((state) => state.setEditor);

  useEffect(() => () => setEditor({ isDefringePickerActive: false }), [setEditor]);

  return (
    <div className="flex items-center justify-between pt-2">
      <Text variant={TextVariants.label}>{t('adjustments.details.defringe')}</Text>
      {!isMonochrome && (
        <HeaderToggleButton
          isActive={isActive}
          onClick={() =>
            setEditor((state) => canvasToolState({ isDefringePickerActive: !state.isDefringePickerActive }))
          }
          tooltip={t('adjustments.details.defringePickerTooltip')}
        >
          <Pipette size={16} />
        </HeaderToggleButton>
      )}
    </div>
  );
}
