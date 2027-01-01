import { describe, expect, it } from 'vitest';
import { queryToRule, ruleToQuery } from '../smartRules';
import { describePill } from '../libraryFilter';

describe('smart album rules', () => {
  it.each(['taken:>=2024-05-01', 'added<=2024-05-01', 'iso:..400', 'taken:2024-01-01..', 'rating:>=4 taken:>=2024'])(
    'keeps "%s" as a query, as no rule says the same',
    (query) => {
      expect(queryToRule(query)).toBeNull();
      expect(describePill(query).conditions).toEqual([]);
    },
  );

  it.each(['taken>2024-05-01', 'iso>=400', 'iso:100..400', 'taken:2024-01-01..2024-02-01'])(
    'gives "%s" back unchanged',
    (query) => expect(ruleToQuery(queryToRule(query)!)).toBe(query),
  );
});
