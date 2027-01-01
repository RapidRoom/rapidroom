import type { TFunction } from 'i18next';
import { ClipboardPaste, Clock, Copy, MapPin, X } from 'lucide-react';
import { copyLocation, pasteLocation, removeLocation, useCopiedLocation } from './photoLocations';
import { openSetLocationFrom } from './setLocationFrom';

/** Copies from the photo that was clicked, and pastes onto the whole selection. */
export const buildLocationMenu = (t: TFunction, path: string, selection: string[]) => ({
  label: t('editor.metadata.gps.title'),
  icon: MapPin,
  submenu: [
    { label: t('photoLocation.copy'), icon: Copy, onClick: () => void copyLocation(path) },
    {
      label: t('photoLocation.paste'),
      icon: ClipboardPaste,
      disabled: useCopiedLocation.getState().gps === null,
      onClick: () => void pasteLocation(selection),
    },
    { label: t('photoLocation.from.title'), icon: Clock, onClick: () => openSetLocationFrom(selection) },
    { label: t('photoLocation.remove'), icon: X, onClick: () => void removeLocation(selection) },
  ],
});
