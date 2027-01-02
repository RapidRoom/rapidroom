import i18n from 'i18next';
import { beforeEach, expect, it, vi } from 'vitest';
import { errorReason, errorText } from '../errors';

beforeEach(() => {
  vi.spyOn(i18n, 't').mockImplementation(((key: string) => key) as typeof i18n.t);
});

it.each([
  ['immich:not-reachable', 'ui.errors.causes.immichNotReachable'],
  ['immich:busy', 'ui.errors.causes.immichBusy'],
  ['immich:key-refused', 'ui.errors.causes.immichKeyRefused'],
  ['immich:not-found', 'ui.errors.causes.immichNotFound'],
  ['immich:no-room', 'ui.errors.causes.immichNoRoom'],
  ['immich:other', 'ui.errors.causes.immichOther'],
])('translates the Immich cause %s instead of showing its code', (code, key) => {
  expect(errorReason(code)).toBe(key);
});

it('translates an Immich export cause without losing the failed file or kept output', () => {
  const error = 'Immich upload of edit.jpg failed: immich:no-room. Output kept at /exports/edit.jpg';
  expect(errorReason(error)).toBe(
    'Immich upload of edit.jpg failed: ui.errors.causes.immichNoRoom. Output kept at /exports/edit.jpg',
  );
});

it('has no code in the messages of other commands that ask the server first', () => {
  expect(errorText('immich:busy')).toBe('ui.errors.causes.immichBusy');
  expect(errorText('a.jpg: immich:not-found\nb.jpg: later')).toBe(
    'a.jpg: ui.errors.causes.immichNotFound\nb.jpg: later',
  );
  expect(errorText(new Error('Permission denied (os error 13)'))).toBe('Permission denied (os error 13)');
});
