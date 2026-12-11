import clsx from 'clsx';
import { RotateCcw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { SECTION_RESET_UNSHOWN_KEYS, sectionDiffersFromDefaults } from '../../utils/rapidroom/sectionReset';

interface SectionResetButtonProps {
  keys: readonly string[];
  onReset(): void;
  section: string;
}

const defaultsOfOpenImage = (state: ReturnType<typeof useEditorStore.getState>): Adjustments =>
  state.selectedImage && state.imageDefaults?.path === state.selectedImage.path
    ? state.imageDefaults.adjustments
    : INITIAL_ADJUSTMENTS;

/**
 * A small reset arrow for a section header. It always takes up its space, so the header
 * does not shift, and shows only while the section's values differ from the defaults.
 */
export default function SectionResetButton({ keys, onReset, section }: SectionResetButtonProps) {
  const { t } = useTranslation();
  const differs = useEditorStore((state) =>
    sectionDiffersFromDefaults(state.adjustments, defaultsOfOpenImage(state), keys, SECTION_RESET_UNSHOWN_KEYS),
  );
  const label = t('editor.adjustments.actions.resetSectionSettings', { section });

  return (
    <button
      type="button"
      aria-label={label}
      aria-hidden={!differs}
      className={clsx(
        'p-1 rounded-full text-text-secondary hover:bg-bg-primary hover:text-text-primary transition-opacity duration-200',
        !differs && 'invisible',
      )}
      data-section-reset=""
      data-tooltip={differs ? label : undefined}
      disabled={!differs}
      onClick={onReset}
      // A compact header is itself a button that folds on Enter and Space; keep those keys here.
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') event.stopPropagation();
      }}
      tabIndex={differs ? 0 : -1}
    >
      <RotateCcw size={14} />
    </button>
  );
}
