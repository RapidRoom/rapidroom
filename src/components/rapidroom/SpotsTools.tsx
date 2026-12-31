import { useTranslation } from 'react-i18next';
import { toggleSpotsView } from '../../hooks/rapidroom/useSpotsView';
import { useShortcut } from '../../hooks/useShortcuts';
import { useEditorStore } from '../../store/useEditorStore';
import { DEFAULT_SPOTS_THRESHOLD } from '../../utils/rapidroom/spotsView';
import Slider from '../ui/Slider';
import Switch from '../ui/Switch';

export default function SpotsTools() {
  const { t } = useTranslation();
  const isOn = useEditorStore((state) => state.spotsViewFor !== null);
  const threshold = useEditorStore((state) => state.spotsThreshold);
  const setEditor = useEditorStore((state) => state.setEditor);
  const shortcut = useShortcut('toggle_spots_view');

  return (
    <div className="mb-4 shrink-0 space-y-2">
      <div data-tooltip={t('editor.spots.visualizeTooltip')} {...shortcut}>
        <Switch label={t('editor.spots.visualize')} checked={isOn} onChange={toggleSpotsView} />
      </div>
      {isOn && (
        <Slider
          label={t('editor.spots.threshold')}
          defaultValue={DEFAULT_SPOTS_THRESHOLD}
          min={0}
          max={100}
          step={1}
          value={threshold}
          fillOrigin="min"
          onChange={(event) => setEditor({ spotsThreshold: Number(event.target.value) })}
        />
      )}
    </div>
  );
}
