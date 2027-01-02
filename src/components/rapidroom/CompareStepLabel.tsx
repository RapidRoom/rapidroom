import { X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../store/useEditorStore';
import { stopStepCompare, useCompareStepName } from '../../store/useCompareStep';
import { isStepCompareOpen } from '../../utils/rapidroom/compareStep';
import { hasSameFrame } from '../../utils/rapidroom/frame';
import { displayHistoryLabel } from '../../utils/rapidroom/historyLabel';

/** Names the History step or Snapshot that before/after shows, on the side where it is. */
export default function CompareStepLabel({ hidden = false }: { hidden?: boolean }) {
  const { t } = useTranslation();
  const step = useEditorStore((state) => (isStepCompareOpen(state) ? state.compareStep : null));
  const isReframed = useEditorStore(
    (state) => !!state.compareStep && !hasSameFrame(state.compareStep.adjustments, state.adjustments),
  );
  const name = useCompareStepName(step);
  if (!step || hidden) return null;

  return (
    <div
      data-testid="compare-step-label"
      className="absolute top-3 left-3 z-50 flex max-w-[45%] items-center gap-1.5 rounded-full bg-black/75 py-1 pl-3 pr-1.5 text-xs text-white shadow-lg"
    >
      <span className="truncate">
        <span className="font-medium">
          {step.kind === 'history'
            ? t('editor.compareStep.step', {
                name: step.label ? displayHistoryLabel(step.label) : t('editor.history.initial'),
              })
            : t('editor.snapshots.historyLabel', { name })}
        </span>
        {isReframed && <span className="ml-1.5 opacity-70">{t('editor.compareStep.framing')}</span>}
      </span>
      <button
        className="shrink-0 rounded-full p-0.5 hover:bg-white/20"
        aria-label={t('editor.compareStep.stop')}
        data-tooltip={t('editor.compareStep.stop')}
        onClick={stopStepCompare}
      >
        <X size={12} />
      </button>
    </div>
  );
}
