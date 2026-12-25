import { describe, expect, it } from 'vitest';
import { searchWords } from './dictionary';
import type { UserWord } from './types';

const word = (reading: string, surface: string, comment = ''): UserWord => ({ reading, surface, pos: '名詞', comment });

describe('searchWords', () => {
  const words = [word('かよいじ', 'Kayoiji', '入力メソッド'), word('ねこ', '猫')];

  it('lists the newest word first without a query', () => {
    expect(searchWords(words, ' ').map((found) => found.reading)).toEqual(['ねこ', 'かよいじ']);
  });

  it('matches the reading in katakana, the surface in any case and the comment', () => {
    for (const query of ['カヨイ', 'KAYO', 'メソッド']) {
      expect(searchWords(words, query)).toEqual([words[0]]);
    }
    expect(searchWords(words, '犬')).toEqual([]);
  });
});
