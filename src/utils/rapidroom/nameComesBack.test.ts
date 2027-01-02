import { expect, it } from 'vitest';
import { startRename } from '../../test/renames';
import { readFollowed } from '../photoWriteQueue';

const A = '/a.jpg';
const B = '/b.jpg';

/** Each read waits for its answer. */
const startReading = () => {
  const answers: Array<(value: string) => void> = [];
  const value = readFollowed(A, () => new Promise<string>((resolve) => answers.push(resolve)));
  return { answers, value };
};
const later = () => new Promise((resolve) => setTimeout(resolve, 5));

it('reads again when another photo had the name in between', async () => {
  const { answers, value } = startReading();
  startRename({ [A]: B })();
  startRename({ [B]: A })();
  answers[0]('of the other photo');
  await later();
  expect(answers).toHaveLength(2);
  answers[1]('its own');
  expect(await value).toBe('its own');
});

it('gives nothing when the photo was deleted and another one has its name', async () => {
  const { answers, value } = startReading();
  startRename({ [A]: null })();
  startRename({ [B]: A })();
  answers[0]('of the other photo');
  await expect(value).rejects.toThrow('just renamed');
});

it('gives what was read when the photo was only deleted meanwhile', async () => {
  const { answers, value } = startReading();
  startRename({ [A]: null })();
  answers[0]('its own');
  expect(await value).toBe('its own');
});
