import i18n from 'i18next';
import { afterAll, expect, it } from 'vitest';
import '../../i18n';
import { nameList } from './nameList';

const names = ['a.jpg', 'b.jpg', 'c.jpg', 'd.jpg'];
const { language } = i18n;
afterAll(() => void i18n.changeLanguage(language));

it.each([
  ['en', 'a.jpg, b.jpg, & c.jpg', 'a.jpg, b.jpg, c.jpg …'],
  ['de', 'a.jpg, b.jpg und c.jpg', 'a.jpg, b.jpg, c.jpg …'],
  ['zh-CN', 'a.jpg、b.jpg和c.jpg', 'a.jpg、b.jpg、c.jpg …'],
])('says "and" before the last name only when no more follow (%s)', async (lng, all, first) => {
  await i18n.changeLanguage(lng);
  expect(nameList(names.slice(0, 3))).toBe(all);
  expect(nameList(names)).toBe(first);
});
