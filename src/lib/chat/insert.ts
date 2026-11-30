// チャットの答えの中のコードブロックを、エディターに入れるボタン。
// ボタンは `.code-block` の中に <pre> と並べて置く。Markdown は HTML の文字列で出すので、
// クリックは会話の要素で 1 つにまとめて受ける (codeAction)。

/** カーソルの位置に入れる (選択範囲があれば置き換える) か、全文を置き換えるか。 */
export type InsertMode = 'insert' | 'replace';

const INSERT_CLASS = 'insert-code';
const REPLACE_CLASS = 'replace-code';

// ラベルは CSS で描く。中身を空にして、選択してコピーした文章に混ぜない。
export const INSERT_BUTTONS_HTML =
  `<button type="button" class="${INSERT_CLASS}" title="エディターのカーソルの位置に挿入" aria-label="エディターに挿入"></button>` +
  `<button type="button" class="${REPLACE_CLASS}" title="エディターの全文を置き換え" aria-label="エディターを置き換え"></button>`;

/** コードブロックの中身。Markdown の描画が末尾に足す改行 1 つを除く。 */
export function codeBlockText(rendered: string): string {
  return rendered.replace(/\r\n?/g, '\n').replace(/\n$/, '');
}

/** エディターに入れるボタンのクリックなら、入れ方と入れる文章を返す。 */
export function codeAction(event: MouseEvent): { mode: InsertMode; text: string } | null {
  const button = (event.target as Element | null)?.closest?.(`button.${INSERT_CLASS}, button.${REPLACE_CLASS}`);
  if (!button) return null;
  const pre = button.closest('.code-block')?.querySelector(':scope > pre');
  if (!pre) return null;
  return {
    mode: button.classList.contains(REPLACE_CLASS) ? 'replace' : 'insert',
    text: codeBlockText(pre.textContent ?? '')
  };
}
