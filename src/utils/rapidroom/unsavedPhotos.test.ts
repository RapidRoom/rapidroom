import { expect, it } from 'vitest';
import '../../i18n';
import { namedReason, noneSaved, unsavedEdits, unsavedText } from './unsavedPhotos';

const photos = (count: number) => Array.from({ length: count }, (_, index) => `/trip/p${index + 1}.jpg`);

it('says how many, which photo and why', () => {
  expect(unsavedText([{ path: '/trip/p2.jpg', reason: 'No space left on device' }], 6)).toBe(
    'Not saved: 1 of 6 photos. p2.jpg: No space left on device',
  );
  expect(unsavedText([{ path: '/trip/p2.jpg', reason: 'No space left on device' }], 1)).toBe(
    'Not saved: p2.jpg: No space left on device',
  );
});

it('says the reason once and names only the first of hundreds of photos', () => {
  expect(unsavedText(noneSaved(photos(400), new Error('This card is read-only')), 400)).toBe(
    'Not saved: 400 of 400 photos. p1.jpg, p2.jpg, & p3.jpg …: This card is read-only',
  );
});

it('takes reasons that differ only by the name of their photo as one', () => {
  const failed = photos(2).map((path) => ({ path, error: `The edits in ${path}.rrdata could not be read` }));
  expect(unsavedText(unsavedEdits(failed), 6)).toBe(
    'Not saved: 2 of 6 photos. p1.jpg & p2.jpg: The edits in p1.jpg.rrdata could not be read',
  );
});

it('names a photo and its copy once, and a photo that failed twice counts once', () => {
  const reason = 'The edits in C:\\trip\\p1.jpg.rrdata could not be read';
  const failed = ['C:\\trip\\p1.jpg', 'C:\\trip\\p1.jpg?vc=1', 'C:\\trip\\p1.jpg'].map((path) => ({ path, reason }));
  expect(unsavedText(failed, 3)).toBe('Not saved: 2 of 3 photos. The edits in p1.jpg.rrdata could not be read');
});

it('says the name once when the reason begins with the whole path', () => {
  const failed = photos(2).map((path) => ({ path, reason: `${path}: No space left on device` }));
  expect(unsavedText(failed.slice(0, 1), 6)).toBe('Not saved: 1 of 6 photos. p1.jpg: No space left on device');
  expect(unsavedText(failed, 6)).toBe('Not saved: 2 of 6 photos. p1.jpg & p2.jpg: No space left on device');
  expect(unsavedText(noneSaved(photos(2), failed[0].reason), 2)).toBe(
    'Not saved: 2 of 2 photos. p1.jpg & p2.jpg: No space left on device',
  );
});

it('names a photo once in a message about one', () => {
  const path = '/trip/p1.jpg?vc=1';
  expect(namedReason({ path, reason: 'Permission denied (os error 13)' })).toBe(
    'p1.jpg: Permission denied (os error 13)',
  );
  for (const reason of ['/trip/p1.jpg: No such file', 'Error: Fallback read failed for /trip/p1.jpg: No such file']) {
    expect(namedReason({ path, reason })).toBe('p1.jpg: No such file');
  }
});
