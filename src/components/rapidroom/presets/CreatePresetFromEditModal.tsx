import { useEffect, useId, useState, type FormEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useModalGate } from '../../../store/useUIStore';
import { usePresetCatalog } from '../../../store/usePresetCatalog';
import {
  defaultPresetEditGroups,
  preparePresetFromEdit,
  presetEditFolders,
  PRESET_EDIT_GROUPS,
  savePresetFromEdit,
  type PresetEditGroup,
  type PresetFromEditOptions,
} from '../../../utils/rapidroom/presetFromEdit';
import type { Preset } from '../../../types/editor';
import Button from '../../ui/Button';
import SegmentedControl from '../../ui/SegmentedControl';

const labels = {
  tone: 'modals.copyPaste.groups.tone',
  color: 'editor.adjustments.sections.color',
  curves: 'editor.adjustments.sections.curves',
  detail: 'editor.adjustments.sections.details',
  effects: 'editor.adjustments.sections.effects',
  masks: 'modals.copyPaste.groups.masks',
  geometry: 'modals.createPresetFromEdit.geometry',
} as const;

export default function CreatePresetFromEditModal({
  onClose,
  onExportXmp,
}: {
  onClose(): void;
  onExportXmp?(preset: Preset): Promise<void>;
}) {
  const { t } = useTranslation();
  const titleId = useId();
  const catalog = usePresetCatalog((state) => state.presets);
  const folders = presetEditFolders(catalog);
  const [name, setName] = useState('');
  const [folderId, setFolderId] = useState('');
  const [presetType, setPresetType] = useState<PresetFromEditOptions['presetType']>('style');
  const [groups, setGroups] = useState<PresetEditGroup[]>([]);
  const [draft, setDraft] = useState<Awaited<ReturnType<typeof preparePresetFromEdit>>>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useModalGate(true, () => {
    if (!saving) onClose();
  });

  useEffect(() => {
    let active = true;
    void preparePresetFromEdit().then(
      (prepared) => {
        if (!active) return;
        // After a failed save, keep the user's ticks that still apply to the fresh edit.
        setGroups((previous) =>
          attempt ? previous.filter((group) => prepared.changes.has(group)) : defaultPresetEditGroups(prepared.changes),
        );
        setDraft(prepared);
      },
      () => {
        if (active) setError(true);
      },
    );
    return () => {
      active = false;
    };
  }, [attempt]);

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!draft || !groups.length || !name.trim() || saving) return;
    setSaving(true);
    setError(false);
    try {
      const preset = await savePresetFromEdit(draft, { name, folderId: folderId || null, presetType, groups });
      onClose();
      void onExportXmp?.(preset);
    } catch {
      // The draft may be stale (edit, photo or settings changed); prepare a fresh one so a retry can work.
      setError(true);
      setSaving(false);
      setDraft(undefined);
      setAttempt((value) => value + 1);
    }
  };

  const fieldClass = 'w-full rounded-md border border-border bg-bg-primary px-3 py-2 text-text-primary';
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/30 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      onClick={saving ? undefined : onClose}
    >
      <form
        className="w-full max-w-lg space-y-4 rounded-lg bg-surface p-6 shadow-xl"
        onSubmit={save}
        onClick={(event) => event.stopPropagation()}
      >
        <h2 id={titleId} className="text-lg font-semibold">
          {onExportXmp ? t('editor.presets.newXmp') : t('modals.configurePreset.titleSave')}
        </h2>
        <fieldset disabled={saving} className="grid grid-cols-2 gap-3">
          <input
            autoFocus
            aria-label={t('modals.configurePreset.placeholder')}
            className={fieldClass}
            placeholder={t('modals.configurePreset.placeholder')}
            maxLength={128}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
          <select
            aria-label={t('editor.presets.types.folder')}
            className={fieldClass}
            value={folderId}
            onChange={(event) => setFolderId(event.target.value)}
          >
            <option value="">{t('modals.createPresetFromEdit.noFolder')}</option>
            {folders.map((folder) => (
              <option key={folder.id} value={folder.id}>
                {folder.name}
              </option>
            ))}
          </select>
        </fieldset>

        <SegmentedControl<PresetFromEditOptions['presetType']>
          variant="embedded"
          value={presetType}
          disabled={saving}
          onChange={setPresetType}
          options={[
            {
              id: 'style',
              label: t('modals.configurePreset.typeStyleLabel'),
              tooltip: t('modals.configurePreset.typeStyleDesc'),
            },
            {
              id: 'tool',
              label: t('modals.configurePreset.typeToolLabel'),
              tooltip: t('modals.configurePreset.typeToolDesc'),
            },
          ]}
        />

        <fieldset disabled={saving} className="space-y-2">
          <legend className="mb-2 font-medium">{t('modals.copyPaste.includedAdjustments')}</legend>
          <div className="grid grid-cols-2 gap-2">
            {PRESET_EDIT_GROUPS.map((group) => (
              <label key={group} className="flex items-center gap-2 has-disabled:opacity-50">
                <input
                  type="checkbox"
                  className="accent-accent"
                  checked={groups.includes(group)}
                  disabled={!draft?.changes.has(group)}
                  onChange={(event) => {
                    const checked = event.target.checked;
                    setGroups((previous) =>
                      checked ? [...previous, group] : previous.filter((item) => item !== group),
                    );
                  }}
                />
                {t(labels[group])}
              </label>
            ))}
          </div>
        </fieldset>

        {!draft && !error && <p role="status">{t('modals.createPresetFromEdit.loading')}</p>}
        {draft?.changes.size === 0 && <p role="status">{t('modals.createPresetFromEdit.noChanges')}</p>}
        {error && <p role="alert">{t('modals.createPresetFromEdit.saveFailed')}</p>}

        <div className="flex justify-end gap-3">
          <Button type="button" className="bg-surface text-text-secondary" onClick={onClose} disabled={saving}>
            {t('modals.configurePreset.cancel')}
          </Button>
          <Button type="submit" disabled={!draft || !name.trim() || !groups.length || saving}>
            {t('modals.configurePreset.save')}
          </Button>
        </div>
      </form>
    </div>
  );
}
