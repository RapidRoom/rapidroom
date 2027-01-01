import { useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import Dropdown, { type OptionItem } from '../ui/Dropdown';
import Slider from '../ui/Slider';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { useHoverPreview } from '../../hooks/useEditorActions';
import type { Adjustments } from '../../utils/adjustments';
import { refreshThumbnailsInView } from '../../utils/thumbnails';
import {
  findCameraProfile,
  useCameraProfiles,
  type CameraProfileEntry,
  type CameraProfileImport,
} from '../../store/useCameraProfiles';

interface CameraProfileRowProps {
  adjustments: Adjustments;
  setAdjustments(updater: (prev: Adjustments) => Adjustments, label?: string): void;
  hasCameraMatch: boolean;
  /** The camera as profiles name it; null for raws that cannot use one, such as merged photos. */
  cameraId?: string | null;
  onDragStateChange?: (isDragging: boolean) => void;
}

const MATCH = 'match';
const NEUTRAL = 'neutral';
const MISSING = 'missing';
const IMPORT = 'import';
const REMOVE = 'remove';
const UNUSABLE = 'unusable';

/** Match Camera stays as it was: the photo falls back on it where the profile is not installed. */
const withProfile = (adjustments: Adjustments, { name, digest }: CameraProfileEntry): Adjustments => ({
  ...adjustments,
  cameraProfile: { name, digest },
  // Another profile starts at its full strength, as in Lightroom.
  cameraProfileAmount: adjustments.cameraProfile?.name === name ? adjustments.cameraProfileAmount : 100,
});

/** Photos that name a profile look different once its file is there or gone. */
const profilesChanged = async () => {
  refreshThumbnailsInView();
  return useCameraProfiles.getState().refresh();
};

/** What a raw starts from: the camera's own JPEG, nothing, or a camera profile. */
export default function CameraProfileRow({
  adjustments,
  setAdjustments,
  hasCameraMatch,
  cameraId,
  onDragStateChange,
}: CameraProfileRowProps) {
  const { t } = useTranslation();
  const entries = useCameraProfiles((state) => state.entries);
  const hoverPreview = useHoverPreview();
  const { cameraProfile } = adjustments;
  const used = findCameraProfile(entries, cameraProfile, cameraId);
  const isMissing = !!cameraProfile && !!cameraId && !used && entries !== null;
  const isMatched = !cameraProfile && hasCameraMatch && !!adjustments.cameraMatch;

  useEffect(() => {
    if (!useCameraProfiles.getState().entries) {
      useCameraProfiles
        .getState()
        .refresh()
        .catch((err) => console.error('Failed to list camera profiles:', err));
    }
  }, []);

  const own = useMemo(() => entries?.filter((entry) => entry.camera === cameraId) ?? [], [entries, cameraId]);

  const options = useMemo(() => {
    const items: OptionItem<string>[] = [];
    if (hasCameraMatch) items.push({ value: MATCH, label: t('adjustments.basic.cameraMatch') });
    items.push({ value: NEUTRAL, label: t('adjustments.basic.profile.neutral') });
    own.forEach((entry, i) => items.push({ value: entry.digest, label: entry.name, separator: i === 0 }));
    if (cameraProfile && !used)
      items.push({
        value: MISSING,
        label: isMissing ? t('adjustments.basic.profile.missing', { name: cameraProfile.name }) : cameraProfile.name,
        disabled: true,
        separator: own.length === 0,
      });
    items.push(
      cameraId
        ? { value: IMPORT, label: t('adjustments.basic.profile.import'), separator: true }
        : {
            value: UNUSABLE,
            label: t('adjustments.basic.profile.unusable'),
            disabled: true,
            separator: !cameraProfile,
          },
    );
    if (used) items.push({ value: REMOVE, label: t('adjustments.basic.profile.remove', { name: used.name }) });
    return items;
  }, [hasCameraMatch, own, cameraProfile, used, isMissing, cameraId, t]);

  const lookFor = (value: string): ((adjustments: Adjustments) => Adjustments) | null => {
    if (value === MATCH || value === NEUTRAL)
      return (previous) => ({ ...previous, cameraMatch: value === MATCH, cameraProfile: null });
    const entry = own.find((candidate) => candidate.digest === value);
    return entry ? (previous) => withProfile(previous, entry) : null;
  };

  const importProfiles = async () => {
    const selected = await open({
      multiple: true,
      filters: [{ name: t('adjustments.basic.profile.files'), extensions: ['dcp', 'DCP'] }],
    });
    if (!selected?.length) return;
    // An import that breaks off can have brought some of the files.
    const result = await invoke<CameraProfileImport>('import_camera_profiles', { sourcePaths: selected }).catch(
      async (err) => {
        await profilesChanged();
        throw err;
      },
    );
    const installed = await profilesChanged();
    const names = (list: string[]) => ({ names: [...new Set(list)].join(', ') });
    const imported = installed.filter((entry) => result.imported.includes(entry.digest));
    const others = imported.filter((entry) => entry.camera !== cameraId);
    if (imported.length > others.length) toast.success(t('adjustments.basic.profile.imported'));
    if (others.length)
      toast.info(t('adjustments.basic.profile.otherCamera', names(others.map((entry) => entry.name))), {
        autoClose: false,
      });
    if (result.blackAndWhite.length)
      toast.warning(t('adjustments.basic.profile.blackAndWhite', names(result.blackAndWhite)), { autoClose: false });
    if (result.failed.length)
      toast.error(t('adjustments.basic.profile.failed', names(result.failed)), { autoClose: false });
  };

  const removeProfile = async (entry: CameraProfileEntry) => {
    await invoke('remove_camera_profile', { digest: entry.digest });
    await profilesChanged();
  };

  const handleChange = (value: string) => {
    hoverPreview.show(null);
    if (value === IMPORT || (value === REMOVE && used)) {
      (value === IMPORT ? importProfiles() : removeProfile(used!)).catch((err) => {
        console.error('Failed to change the camera profiles:', err);
        toast.error(String(err));
      });
      return;
    }
    const look = lookFor(value);
    if (look) setAdjustments(look);
  };

  const value = used?.digest ?? (cameraProfile ? MISSING : isMatched ? MATCH : NEUTRAL);
  // The narrowest panel cannot hold a long name, so pointing shows it whole.
  const tooltip = cameraProfile
    ? options.find((option) => option.value === value)?.label
    : isMatched
      ? t('adjustments.basic.cameraMatchDesc')
      : undefined;

  const handleAmountChange = (key: 'cameraMatchAmount' | 'cameraProfileAmount', value: string | number) => {
    const amount = parseFloat(String(value));
    setAdjustments((previous) => ({ ...previous, [key]: amount }));
  };

  return (
    <div className="mb-3">
      {/* The name has a line of its own: beside the label it was cut off. */}
      <div data-tooltip={tooltip}>
        <Text variant={TextVariants.label} className="block mb-1">
          {t('adjustments.basic.profile.label')}
        </Text>
        <Dropdown
          menuFitsContent
          onChange={handleChange}
          onHover={(value) => {
            if (value === null) hoverPreview.leave();
            else hoverPreview.show(lookFor(value));
          }}
          options={options}
          triggerClassName="bg-surface-secondary mr-0! px-2! py-1.5!"
          value={value}
        />
      </div>
      {cameraProfile && (isMissing || !cameraId) && (
        <Text variant={TextVariants.small} color={TextColors.secondary} className="mt-1" role="status">
          {t(cameraId ? 'adjustments.basic.profile.missingDesc' : 'adjustments.basic.profile.unusableDesc', {
            name: cameraProfile.name,
          })}
        </Text>
      )}
      {isMatched && (
        <Slider
          resetKey="cameraMatchAmount"
          label={t('adjustments.basic.cameraMatchAmount')}
          defaultValue={100}
          max={100}
          min={0}
          onChange={(e) => handleAmountChange('cameraMatchAmount', e.target.value)}
          step={1}
          value={adjustments.cameraMatchAmount ?? 100}
          onDragStateChange={onDragStateChange}
        />
      )}
      {cameraProfile && cameraId && (
        <Slider
          resetKey="cameraProfileAmount"
          label={t('adjustments.basic.cameraProfileAmount')}
          defaultValue={100}
          max={100}
          min={0}
          onChange={(e) => handleAmountChange('cameraProfileAmount', e.target.value)}
          step={1}
          value={adjustments.cameraProfileAmount ?? 100}
          onDragStateChange={onDragStateChange}
        />
      )}
    </div>
  );
}
