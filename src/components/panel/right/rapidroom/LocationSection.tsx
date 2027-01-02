import { useEffect, useRef, useState, type ComponentType } from 'react';
import { ClipboardPaste, Clock, Copy, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import Text from '../../../ui/Text';
import { TextColors, TextVariants } from '../../../../types/typography';
import OpenStreetMapEmbed from '../OpenStreetMapEmbed';
import { formatCoordinates, parseLocation, type LocationError } from '../../../../utils/rapidroom/parseLocation';
import {
  copyLocation,
  pasteLocation,
  removeLocation,
  setLocation,
  useCopiedLocation,
  type LoadedLocations,
} from '../../../../utils/rapidroom/photoLocations';
import { openSetLocationFrom } from '../../../../utils/rapidroom/setLocationFrom';

interface LocationSectionProps {
  Item: ComponentType<{ label: string; value: unknown }>;
  activePath: string;
  fileGps: { lat: number | null; lon: number | null };
  locations: LoadedLocations;
  targetPaths: string[];
}

function LocationInput({ isMixed, targetPaths, value }: { isMixed: boolean; targetPaths: string[]; value: string }) {
  const { t, i18n } = useTranslation();
  const [draft, setDraft] = useState(value);
  const [error, setError] = useState<LocationError | null>(null);
  const isEditing = useRef(false);

  useEffect(() => {
    if (!isEditing.current) setDraft(value);
  }, [value]);

  const reset = (text: string) => {
    isEditing.current = false;
    setError(null);
    setDraft(text);
  };

  const commit = async () => {
    if (!isEditing.current) return;
    const text = draft.trim();
    if (text === value) {
      reset(value);
      return;
    }
    const place = text ? parseLocation(text, i18n?.language) : null;
    if (place && 'error' in place) {
      setError(place.error);
      return;
    }
    reset(place ? formatCoordinates(place) : '');
    if (!(place ? await setLocation(place, targetPaths) : await removeLocation(targetPaths)) && !isEditing.current)
      setDraft(value);
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    event.stopPropagation();
    if (event.key === 'Enter') void commit();
    if (event.key === 'Escape') {
      reset(value);
      event.currentTarget.blur();
    }
  };

  return (
    <div className="flex flex-col gap-1">
      <input
        type="text"
        value={draft}
        aria-invalid={error !== null}
        aria-label={t('photoLocation.enter')}
        placeholder={isMixed ? t('photoLocation.mixed') : t('photoLocation.enter')}
        onChange={(event) => {
          isEditing.current = true;
          setError(null);
          setDraft(event.target.value);
        }}
        onBlur={() => void commit()}
        onKeyDown={handleKeyDown}
        className={clsx(
          'w-full bg-bg-secondary/40 border rounded-sm px-2 py-1 text-xs text-text-primary outline-hidden',
          'hover:bg-bg-secondary/80 focus:bg-bg-secondary transition-colors placeholder:text-text-tertiary',
          error ? 'border-red-500' : 'border-surface/50 hover:border-text-tertiary/40 focus:border-accent',
          isMixed && 'placeholder:italic',
        )}
      />
      {error && (
        <Text role="alert" variant={TextVariants.small} color={TextColors.error}>
          {t(`photoLocation.errors.${error}`)}
        </Text>
      )}
    </div>
  );
}

export default function LocationSection({ Item, activePath, fileGps, locations, targetPaths }: LocationSectionProps) {
  const { t } = useTranslation();
  const copied = useCopiedLocation((state) => state.gps);
  const { active, shared, isMixed } = locations;
  const gps = shared?.gps ?? null;
  const { lat, lon } = fileGps;
  const buttons = [
    { id: 'copy', icon: Copy, disabled: !active?.gps, run: () => copyLocation(activePath) },
    { id: 'paste', icon: ClipboardPaste, disabled: !copied, run: () => pasteLocation(targetPaths) },
    { id: 'from.title', icon: Clock, disabled: false, run: () => openSetLocationFrom(targetPaths) },
    { id: 'remove', icon: X, disabled: !isMixed && !gps, run: () => removeLocation(targetPaths) },
  ] as const;

  return (
    <div>
      <div className="flex items-center justify-between mb-3">
        <Text variant={TextVariants.heading}>{t('editor.metadata.gps.title')}</Text>
        <div className="flex gap-1">
          {buttons.map(({ id, icon: Icon, disabled, run }) => (
            <button
              key={id}
              type="button"
              aria-label={t(`photoLocation.${id}`)}
              data-tooltip={t(`photoLocation.${id}`)}
              disabled={disabled}
              onClick={() => void run()}
              className="p-1 rounded-md text-text-secondary hover:text-text-primary hover:bg-surface transition-colors disabled:opacity-40 disabled:pointer-events-none"
            >
              <Icon size={14} />
            </button>
          ))}
        </div>
      </div>
      <div className="bg-surface border border-surface rounded-xl p-3 flex flex-col gap-3">
        {/* The map is a request to openstreetmap.org. It stays with the photo's own GPS, as before. */}
        {gps && active?.fromFile && lat !== null && lon !== null && (
          <div className="relative rounded-md overflow-hidden shadow-sm">
            <OpenStreetMapEmbed lat={lat} lon={lon} />
            <a
              className="absolute inset-0 cursor-pointer hover:bg-black/10 transition-colors"
              href={`https://www.openstreetmap.org/?mlat=${lat}&mlon=${lon}#map=15/${lat}/${lon}`}
              rel="noopener noreferrer"
              target="_blank"
              data-tooltip={t('editor.metadata.gps.clickToOpenTooltip')}
            ></a>
          </div>
        )}
        <LocationInput
          key={targetPaths.join('\n')}
          isMixed={isMixed}
          targetPaths={targetPaths}
          value={gps ? formatCoordinates(gps) : ''}
        />
        {gps && (
          <div className="flex flex-col gap-0.5">
            <Item label={t('editor.metadata.gps.latitude')} value={gps.lat.toFixed(6)} />
            <Item label={t('editor.metadata.gps.longitude')} value={gps.lon.toFixed(6)} />
            {gps.alt != null && <Item label={t('editor.metadata.gps.altitude')} value={`${gps.alt} m`} />}
          </div>
        )}
      </div>
    </div>
  );
}
