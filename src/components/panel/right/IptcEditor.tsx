import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import type { ParseKeys } from 'i18next';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { Invokes } from '../../../types/invokes';
import { IptcFields, IptcLocation } from '../../../types/organize';
import { bumpMetaRevision, useOrganizeStore } from '../../../store/useOrganizeStore';
import { goneFrom, photosLeft } from '../../../utils/filterExitUndo';
import { sendValues } from '../../../utils/libraryMetadataWrites';
import { reportLibraryError, undoable } from '../../../utils/libraryOps';
import { NOTHING_STEPPED } from '../../../utils/libraryUndo';
import {
  noneSaved,
  reportUnsaved,
  saveGroups,
  savedPhotosStep,
  withoutUnsaved,
  type UnsavedPhoto,
} from '../../../utils/rapidroom/unsavedPhotos';
import { guardOfflineCommand } from '../../../utils/offlinePolicy';
import {
  askedAt,
  askImmich,
  inValueOrder,
  namesNow,
  namesSince,
  reportUnread,
  type ValueEdit,
} from '../../../utils/rapidroom/pendingValues';

type TextField = 'title' | 'caption' | 'creator' | 'copyright';
type LocationField = keyof IptcLocation;
type FieldId = TextField | LocationField;

const TEXT_FIELDS: Array<TextField> = ['title', 'caption', 'creator', 'copyright'];
const LOCATION_FIELDS: Array<LocationField> = ['sublocation', 'city', 'state', 'country', 'countryCode'];

type FieldValues = Record<FieldId, string> & { cleared?: Array<string> };

const EMPTY_VALUES: FieldValues = {
  title: '',
  caption: '',
  creator: '',
  copyright: '',
  sublocation: '',
  city: '',
  state: '',
  country: '',
  countryCode: '',
};

const isLocationField = (field: FieldId): field is LocationField => (LOCATION_FIELDS as Array<string>).includes(field);

type StoredMeta = Partial<Record<TextField, string>> & {
  location?: Partial<Record<string, string>> | null;
  cleared?: Array<string>;
};

const readValues = (meta: StoredMeta = {}): FieldValues => {
  const location = meta.location ?? {};
  return {
    title: meta.title ?? '',
    caption: meta.caption ?? '',
    creator: meta.creator ?? '',
    copyright: meta.copyright ?? '',
    sublocation: location.sublocation ?? '',
    city: location.city ?? '',
    state: location.state ?? '',
    country: location.country ?? '',
    countryCode: location.country_code ?? '',
    cleared: meta.cleared,
  };
};

interface LoadedMetas {
  metas: Record<string, StoredMeta>;
  unread: Array<UnsavedPhoto>;
}

const loadShownValues = async (wanted: Array<string>) => {
  const { metas, unread } = await invoke<LoadedMetas>(Invokes.LoadMetaForPaths, { paths: wanted });
  const paths = withoutUnsaved(wanted, unread);
  return { paths, values: paths.map((path) => readValues(metas[path])), unread };
};

const withField = (patch: IptcFields, field: FieldId, value: string): IptcFields =>
  isLocationField(field) ? { ...patch, location: { ...patch.location, [field]: value } } : { ...patch, [field]: value };

const patchedFields = (patch: IptcFields): Array<FieldId> => [
  ...TEXT_FIELDS.filter((field) => patch[field] !== undefined),
  ...LOCATION_FIELDS.filter((field) => patch.location?.[field] !== undefined),
];

interface MetaWrite {
  paths: Array<string>;
  patch: IptcFields;
}

const restoreWrites = (paths: Array<string>, before: Array<FieldValues>, fields: Array<FieldId>) => {
  const groups = new Map<string, MetaWrite>();
  paths.forEach((path, index) => {
    const values = before[index];
    const untouched = fields.filter((field) => !values[field] && !values.cleared?.includes(field));
    const patch = fields.reduce((next, field) => withField(next, field, values[field]), { untouched } as IptcFields);
    const key = JSON.stringify(patch);
    const group = groups.get(key);
    if (group) group.paths.push(path);
    else groups.set(key, { paths: [path], patch });
  });
  return [...groups.values()];
};

/** `unread` are named in the message as well. */
const writeMeta = async (writes: Array<MetaWrite>, failed: Array<UnsavedPhoto>, unread: Array<UnsavedPhoto>) => {
  const left = new Set(await photosLeft(writes.flatMap(({ paths }) => paths)));
  if (left.size === 0) return NOTHING_STEPPED;
  try {
    const groups = writes
      .map((write) => ({ ...write, paths: write.paths.filter((path) => left.has(path)) }))
      .filter(({ paths }) => paths.length > 0);
    const { unsaved, isAnySaved } = await sendValues(
      () =>
        saveGroups(groups, async ({ paths, patch }) => {
          const write = invoke<UnsavedPhoto[] | null>(Invokes.SetMetaForPaths, { paths, patch });
          return [...((await write.catch((error) => noneSaved(paths, error))) ?? []), ...unread];
        }),
      [...left],
    );
    failed.push(...unsaved);
    return isAnySaved;
  } finally {
    bumpMetaRevision();
  }
};

/** False when no photo got the text. */
const applyMetaPatch = async (wanted: Array<string>, patch: IptcFields, label: string) => {
  if (wanted.length === 0 || !guardOfflineCommand(Invokes.SetMetaForPaths)) return false;
  return inValueOrder(askedAt(), (edit) => applyMetaPatchInTurn(wanted, patch, label, edit));
};

const applyMetaPatchInTurn = async (wanted: Array<string>, patch: IptcFields, label: string, edit: ValueEdit) => {
  const named = await namesNow(wanted, edit);
  if (!named) {
    // An undo took the entry back before it was saved: the field shows the saved text again.
    bumpMetaRevision();
    return true;
  }
  const unknown = new Set(await askImmich(named));
  const known = named.filter((path) => !unknown.has(path));
  if (unknown.size > 0) reportUnread(named);
  if (known.length === 0) return false;
  let before: Awaited<ReturnType<typeof loadShownValues>>;
  try {
    before = await loadShownValues(known);
  } catch (err) {
    reportLibraryError(err);
    return false;
  }
  // One that can't be read now has no values that Undo could bring back.
  const { paths, values, unread } = before;
  if (paths.length === 0) {
    reportUnsaved(unread, named);
    return false;
  }
  let unsaid = unread;
  const step = savedPhotosStep(
    [{ paths, patch }],
    restoreWrites(paths, values, patchedFields(patch)),
    (writes, failed) => {
      const unread = unsaid;
      unsaid = [];
      return writeMeta(writes, failed, unread);
    },
  );
  return undoable(label, step.apply, step.revert, { at: edit.at, passesOn: true, countGone: goneFrom(step.paths) });
};

const sharedValue = (loaded: Array<FieldValues>, field: FieldId) => {
  const distinct = new Set(loaded.map((values) => values[field]));
  return { value: distinct.size === 1 ? [...distinct][0] : '', mixed: distinct.size > 1 };
};

function IptcField({
  field,
  loaded,
  mixed,
  multiline,
  onSave,
  paths,
  value,
}: {
  field: FieldId;
  loaded: Array<FieldValues>;
  mixed: boolean;
  multiline?: boolean;
  onSave(value: string): Promise<boolean>;
  paths: Array<string>;
  value: string;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(value);
  const [isUnsaved, setIsUnsaved] = useState(false);
  const editingRef = useRef(false);
  // The text that was typed is being saved, or could not be saved: it stays in the field.
  const isHeldRef = useRef(false);
  const savesRef = useRef(0);
  const shownRef = useRef({ loaded, value });
  shownRef.current = { loaded, value };

  const release = () => {
    savesRef.current += 1;
    isHeldRef.current = false;
    setIsUnsaved(false);
  };

  useEffect(release, [paths]);

  // Also when the same value is loaded again, as when only some of the photos got the new text.
  useEffect(() => {
    if (!editingRef.current && !isHeldRef.current) setDraft(value);
  }, [value, loaded]);

  const save = async (next: string) => {
    release();
    isHeldRef.current = true;
    const turn = savesRef.current;
    const before = shownRef.current.loaded;
    const isSaved = await onSave(next);
    if (turn !== savesRef.current) return;
    isHeldRef.current = !isSaved;
    setIsUnsaved(!isSaved);
    const now = shownRef.current;
    if (isSaved && !editingRef.current && now.loaded !== before) setDraft(now.value);
  };

  const commit = () => {
    // Escape has just given the saved text back.
    if (!editingRef.current && !(isUnsaved && isHeldRef.current)) return;
    editingRef.current = false;
    const next = draft.trim();
    if (next !== value.trim() || (mixed && next)) {
      void save(next);
      return;
    }
    release();
    setDraft(value);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => {
    e.stopPropagation();
    if (e.key === 'Enter' && (!multiline || !e.shiftKey)) {
      e.preventDefault();
      (e.target as HTMLElement).blur();
    }
    if (e.key === 'Escape') {
      editingRef.current = false;
      release();
      setDraft(value);
      (e.target as HTMLElement).blur();
    }
  };

  const shared = {
    value: draft,
    placeholder: mixed ? t('metadata.iptc.mixed') : undefined,
    onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => {
      editingRef.current = true;
      setDraft(e.target.value);
    },
    onBlur: commit,
    onKeyDown: handleKeyDown,
    'aria-invalid': isUnsaved,
    'data-tooltip': isUnsaved ? t('metadata.iptc.unsaved') : undefined,
    className: clsx(
      'w-full bg-bg-secondary/40 border rounded-sm px-2 py-1 text-xs text-text-primary outline-hidden',
      'hover:bg-bg-secondary/80 focus:border-accent focus:bg-bg-secondary transition-colors',
      isUnsaved ? 'border-red-500' : 'border-surface/50 hover:border-text-tertiary/40',
      mixed && 'placeholder:italic placeholder:text-text-tertiary',
    ),
  };

  return (
    <label className={clsx('flex gap-3 py-1 px-2', multiline ? 'items-start' : 'items-center')}>
      <Text
        variant={TextVariants.small}
        color={TextColors.secondary}
        weight={TextWeights.medium}
        className={clsx('w-24 shrink-0 truncate', multiline && 'mt-1')}
      >
        {t(`metadata.iptc.fields.${field}` as ParseKeys)}
      </Text>
      {multiline ? (
        <textarea rows={3} {...shared} className={clsx(shared.className, 'resize-none')} />
      ) : (
        <input type="text" {...shared} />
      )}
    </label>
  );
}

export default function IptcEditor({ targetPaths }: { targetPaths: Array<string> }) {
  const { t } = useTranslation();
  const revision = useOrganizeStore((state) => state.metaRevision);
  const [loaded, setLoaded] = useState<Array<FieldValues>>([]);
  const target = useMemo(() => ({ paths: [...new Set(targetPaths)], now: namesSince() }), [targetPaths.join('\n')]);
  // Another photo can open while a text is typed, such as a new shot from the camera. The text belongs to
  // the photos it was started for, so the fields stay with them until it is finished.
  const [typedFor, setTypedFor] = useState<typeof target | null>(null);
  const { paths, now } = typedFor ?? target;

  useEffect(() => setLoaded([]), [paths]);

  useEffect(() => {
    let cancelled = false;
    loadShownValues(paths.map(now))
      .then(({ values }) => values)
      .catch(() => paths.map(() => ({ ...EMPTY_VALUES })))
      .then((values) => !cancelled && setLoaded(values));
    return () => {
      cancelled = true;
    };
  }, [paths, revision]);

  const state = useMemo(
    () =>
      Object.fromEntries(
        [...TEXT_FIELDS, ...LOCATION_FIELDS].map((field) => [field, sharedValue(loaded, field)]),
      ) as Record<FieldId, { value: string; mixed: boolean }>,
    [loaded],
  );

  const save = (field: FieldId, value: string) => {
    const name = t(`metadata.iptc.fields.${field}` as ParseKeys);
    return applyMetaPatch(paths.map(now), withField({}, field, value), t('library.navigator.actions.edit', { name }));
  };

  const renderField = (field: FieldId, multiline = false) => (
    <IptcField
      key={field}
      field={field}
      loaded={loaded}
      paths={paths}
      value={state[field].value}
      mixed={state[field].mixed}
      multiline={multiline}
      onSave={(value) => save(field, value)}
    />
  );

  return (
    <div
      className="flex flex-col gap-0.5"
      onInput={() => setTypedFor((current) => current ?? target)}
      onBlur={() => setTypedFor(null)}
    >
      {renderField('title')}
      {renderField('caption', true)}
      {renderField('creator')}
      {renderField('copyright')}
      <Text
        variant={TextVariants.small}
        color={TextColors.primary}
        weight={TextWeights.semibold}
        className="uppercase tracking-wider px-2 pt-3 pb-1"
      >
        {t('metadata.iptc.location')}
      </Text>
      {LOCATION_FIELDS.map((field) => renderField(field))}
    </div>
  );
}
