import type { UserWord } from './types';

/** 一覧に 1 度に並べる語の数。数万語を取り込んだ時に、画面が固まらないようにする。 */
export const LISTED_WORDS = 300;
/** 取り込むファイルの大きさの上限。`kayoiji-core` の `FILE_MAX_BYTES` と同じ。 */
export const IMPORT_MAX_BYTES = 8 * 1024 * 1024;

function toHiragana(text: string): string {
  return text.replace(/[ァ-ヶ]/g, (c) => String.fromCharCode(c.charCodeAt(0) - 0x60));
}

/** 読み・表記・コメントのどれかに `query` を含む語。新しく登録したものを先に並べる。 */
export function searchWords(words: UserWord[], query: string): UserWord[] {
  const newest = [...words].reverse();
  const text = query.trim().toLowerCase();
  if (!text) return newest;
  const reading = toHiragana(text);
  return newest.filter(
    (word) =>
      word.reading.includes(reading) ||
      word.surface.toLowerCase().includes(text) ||
      word.comment.toLowerCase().includes(text)
  );
}

export function isSameWord(a: UserWord, b: UserWord): boolean {
  return a.reading === b.reading && a.surface === b.surface;
}
