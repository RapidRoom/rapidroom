import { useEffect, useMemo, useState } from 'react';
import { Edit, Save, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { usePresets, type UserPreset } from '../../hooks/usePresets';
import { debouncedSetHistory } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { CURVE_ADJUSTMENT_KEYS, type Adjustments } from '../../utils/adjustments';
import { sameAdjustmentValue } from '../../utils/editHistory';
import { commitPresetApplication, preparePresetApplication } from '../../utils/presetApplication';
import type { Preset } from '../../types/editor';
import Dropdown from '../ui/Dropdown';
import CreateFolderModal from '../modals/CreateFolderModal';
import RenameFolderModal from '../modals/RenameFolderModal';

interface CurvePresetControlProps {
  adjustments: Adjustments;
  setAdjustments(updater: (prev: Adjustments) => Adjustments): void;
}

export default function CurvePresetControl({ adjustments, setAdjustments }: CurvePresetControlProps) {
  const { t } = useTranslation();
  const isReady = useEditorStore((state) => state.selectedImage?.isReady ?? false);
  const { addCurvePreset, deleteItem, hasCurveChanges, isLoading, presets, renameItem } = usePresets(adjustments);
  const [selectedPresetId, setSelectedPresetId] = useState<string | null>(null);
  const [isSaveOpen, setIsSaveOpen] = useState(false);
  const [isRenameOpen, setIsRenameOpen] = useState(false);

  const curvePresets = useMemo(
    () =>
      presets.flatMap((item: UserPreset) => {
        if (item.preset?.curvePreset) return [item.preset];
        return item.folder?.children.filter((preset) => preset.curvePreset) ?? [];
      }),
    [presets],
  );
  const selectedPreset = curvePresets.find((preset) => preset.id === selectedPresetId) ?? null;

  useEffect(() => {
    if (!selectedPreset) return;
    const curveChanged = CURVE_ADJUSTMENT_KEYS.some((key) => {
      const curveKey = key as keyof Adjustments;
      return (
        Object.prototype.hasOwnProperty.call(selectedPreset.adjustments, curveKey) &&
        !sameAdjustmentValue(adjustments[curveKey], selectedPreset.adjustments[curveKey])
      );
    });
    if (curveChanged) setSelectedPresetId(null);
  }, [adjustments, selectedPreset]);

  const applyPreset = (preset: Preset) => {
    debouncedSetHistory.flush();
    try {
      const plan = preparePresetApplication(preset, 100);
      commitPresetApplication(plan, (next) => setAdjustments(() => next));
      setSelectedPresetId(preset.id);
      debouncedSetHistory.flush();
    } catch (error) {
      toast.info(String(error instanceof Error ? error.message : error));
    }
  };

  const handleOpenSave = () => {
    void hasCurveChanges().then((hasChanges) => {
      if (hasChanges) setIsSaveOpen(true);
    });
  };

  const handleSave = async (name: string) => {
    const preset = await addCurvePreset(name);
    if (preset) setSelectedPresetId(preset.id);
  };

  const handleDelete = () => {
    if (!selectedPreset) return;
    deleteItem(selectedPreset.id);
    setSelectedPresetId(null);
  };

  return (
    <div className="flex items-center gap-0.5 mb-2">
      <Dropdown
        className="min-w-0 flex-1"
        disabled={!isReady || isLoading}
        onChange={(id) => {
          const preset = curvePresets.find((item) => item.id === id);
          if (preset) applyPreset(preset);
        }}
        options={curvePresets.map((preset) => ({ label: preset.name, value: preset.id }))}
        placeholder={t('adjustments.curves.presets.select')}
        triggerClassName="bg-surface-secondary mr-0! px-2! py-1.5! gap-1"
        value={selectedPresetId}
      />
      <button
        aria-label={t('adjustments.curves.presets.save')}
        className="shrink-0 p-1.5 rounded-full hover:bg-surface-secondary text-text-secondary hover:text-text-primary disabled:opacity-40"
        data-tooltip={t('adjustments.curves.presets.save')}
        disabled={!isReady || isLoading}
        onClick={handleOpenSave}
        type="button"
      >
        <Save size={14} />
      </button>
      {selectedPreset && (
        <>
          <button
            aria-label={t('adjustments.curves.presets.rename')}
            className="shrink-0 p-1.5 rounded-full hover:bg-surface-secondary text-text-secondary hover:text-text-primary"
            data-tooltip={t('adjustments.curves.presets.rename')}
            onClick={() => setIsRenameOpen(true)}
            type="button"
          >
            <Edit size={14} />
          </button>
          <button
            aria-label={t('adjustments.curves.presets.delete')}
            className="shrink-0 p-1.5 rounded-full hover:bg-surface-secondary text-text-secondary hover:text-text-primary"
            data-tooltip={t('adjustments.curves.presets.delete')}
            onClick={handleDelete}
            type="button"
          >
            <Trash2 size={14} />
          </button>
        </>
      )}
      <CreateFolderModal
        buttonText={t('adjustments.curves.presets.save')}
        isOpen={isSaveOpen}
        onClose={() => setIsSaveOpen(false)}
        onSave={handleSave}
        placeholder={t('adjustments.curves.presets.namePlaceholder')}
        title={t('adjustments.curves.presets.saveTitle')}
      />
      <RenameFolderModal
        buttonText={t('adjustments.curves.presets.rename')}
        currentName={selectedPreset?.name ?? ''}
        isOpen={isRenameOpen}
        onClose={() => setIsRenameOpen(false)}
        onSave={(name) => {
          if (selectedPreset) renameItem(selectedPreset.id, name);
        }}
        placeholder={t('adjustments.curves.presets.namePlaceholder')}
        title={t('adjustments.curves.presets.renameTitle')}
      />
    </div>
  );
}
