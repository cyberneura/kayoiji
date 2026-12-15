import type { Mode } from './types';

/** テキストエリアの内容。未確定文字列は `before` と `after` の間にある。 */
export interface PadText {
  before: string;
  preedit: string;
  after: string;
}

/** エンジンへ渡すキー。Rust 側の `PadKey` と同じ形。 */
export type PadKey =
  | { type: 'char'; value: string }
  | { type: 'space' }
  | { type: 'enter' }
  | { type: 'backspace' }
  | { type: 'escape' }
  | { type: 'tab' }
  | { type: 'up' }
  | { type: 'down' }
  | { type: 'left' }
  | { type: 'right' }
  | { type: 'shift_left' }
  | { type: 'shift_right' }
  | { type: 'henkan' }
  | { type: 'muhenkan' }
  | { type: 'force_english' }
  | { type: 'katakana' }
  | { type: 'hiragana' }
  | { type: 'symbols' };

/** エンジンの出力。`commit`、`preedit` の順に適用する。 */
export interface PadOutput {
  consumed: boolean;
  commit: string;
  preedit: string;
  /** 未確定文字列の中で、候補を選んでいる (または打ち直している) 文節の範囲 (先頭からの文字数と長さ)。 */
  focus: [number, number] | null;
  /** 未確定文字列の中の、キャレットの位置 (先頭からの文字数)。文節を打ち直している間だけ入る。 */
  caret: number | null;
}

export interface KeyInfo {
  key: string;
  /** キーの物理的な位置。「変換」「無変換」は `key` の値が環境で違うので、こちらで見分ける。 */
  code: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  repeat: boolean;
}

/**
 * キーボードイベントをエンジンのキーに読み替える。
 * カーソル移動やショートカットなど、エンジンに渡さないキーは null を返す。
 */
export function keyFromEvent(event: KeyInfo, mode: Mode): PadKey | null {
  const movesCaret = mode === 'direct';
  // 「変換」「かな」と「無変換」「英数」。修飾キーより先に見て、どの状態でもエンジンに渡す。
  if (event.code === 'Convert' || event.code === 'Lang1') return { type: 'henkan' };
  if (event.code === 'NonConvert' || event.code === 'Lang2') return { type: 'muhenkan' };
  // KayoijiPad には設定が無いので、入力メソッドの既定のキーだけを使う。
  const typing = mode === 'composing' || mode === 'converting';
  if (typing && event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
    switch (event.key) {
      case 'i':
        return { type: 'katakana' };
      case 'u':
        return { type: 'hiragana' };
      case 'o':
        return { type: 'symbols' };
    }
  }
  if (event.metaKey || event.altKey) return null;
  if (event.ctrlKey) {
    switch (event.key) {
      case ';':
        return { type: 'force_english' };
      case 'k':
        return { type: 'katakana' };
      default:
        return null;
    }
  }
  switch (event.key) {
    case ' ':
      return event.shiftKey && mode === 'converting' ? { type: 'up' } : { type: 'space' };
    case 'Enter':
      return { type: 'enter' };
    case 'Backspace':
      return { type: 'backspace' };
    case 'Escape':
      return { type: 'escape' };
    case 'Tab':
      return { type: 'tab' };
    // 矢印キーは、入力中・変換中・メニューを出している間はエンジンに渡す。それ以外はカーソル移動。
    case 'ArrowUp':
      return movesCaret ? null : { type: 'up' };
    case 'ArrowDown':
      return movesCaret ? null : { type: 'down' };
    case 'ArrowLeft':
      if (movesCaret) return null;
      return event.shiftKey ? { type: 'shift_left' } : { type: 'left' };
    case 'ArrowRight':
      if (movesCaret) return null;
      return event.shiftKey ? { type: 'shift_right' } : { type: 'right' };
    case 'F7':
      return { type: 'katakana' };
    case 'F10':
      return { type: 'force_english' };
  }
  // 1 文字のキーだけが文字入力。"Shift" や "ArrowLeft" のような名前は文字ではない。
  if ([...event.key].length !== 1) return null;
  // キーを押し続けて同じ文字を並べるのは、日本語の入力ではない。
  if (event.repeat && mode === 'direct') return null;
  return { type: 'char', value: event.key };
}

function dropLast(text: string, count: number): string {
  if (count <= 0) return text;
  const characters = [...text];
  return characters.slice(0, Math.max(0, characters.length - count)).join('');
}

/** エンジンに渡さなかった時に、キーがテキストに対して行う編集。 */
function typed(before: string, key: PadKey): string {
  switch (key.type) {
    case 'char':
      return before + key.value;
    case 'space':
      return before + ' ';
    case 'enter':
      return before + '\n';
    case 'tab':
      return before + '\t';
    case 'backspace':
      return dropLast(before, 1);
    default:
      return before;
  }
}

/**
 * 利用者がテキストエリアを直接編集していたら (貼り付けなど)、編集後の内容を返す。
 * していなければ `text` をそのまま返す。
 *
 * エンジンの応答を待つ間の編集は、こちらが持っているテキストには入っていない。そのまま応答を
 * 表示すると、編集を古い内容で上書きしてしまう。
 */
export function adoptNativeEdit(
  text: PadText,
  value: string,
  selectionStart: number,
  selectionEnd: number
): PadText {
  if (value === text.before + text.preedit + text.after) return text;
  return { before: value.slice(0, selectionStart), preedit: '', after: value.slice(selectionEnd) };
}

/**
 * エンジンの出力をテキストに適用する。`key` は出力の元になったキーで、
 * エンジンが消費しなかった時はキー本来の編集を行う。
 */
export function applyOutput(text: PadText, output: PadOutput, key: PadKey | null): PadText {
  let before = text.before + output.commit;
  if (!output.consumed && key) {
    before = typed(before, key);
  }
  return { before, preedit: output.preedit, after: text.after };
}

/**
 * 未確定文字列のうち、選択範囲として見せる部分を UTF-16 の位置で返す。
 * 文節を打ち直している間 (`caret` がある) は、その位置にキャレットを置く。打っているかなを選択すると、
 * 文節の中のどこまで打ったのかが見えない。変換中は候補を選んでいる文節、それ以外は未確定文字列の全体。
 */
export function preeditSelection(
  text: PadText,
  focus: [number, number] | null,
  caret: number | null = null
): [number, number] {
  const start = text.before.length;
  const characters = [...text.preedit];
  const units = (from: number, to: number) => characters.slice(from, to).join('').length;
  if (caret !== null) {
    const position = start + units(0, caret);
    return [position, position];
  }
  if (!focus) return [start, start + text.preedit.length];
  const head = units(0, focus[0]);
  return [start + head, start + head + units(focus[0], focus[0] + focus[1])];
}

/**
 * 未確定文字列を、エンジンが確定した文字列に置き換える。表示していた未確定文字列と同じとは限らない
 * (何も打っていない文節の打ち直しは、打ち直す前の変換で確定する)。
 */
export function commitPreedit(text: PadText, committed: string): PadText {
  return { before: text.before + committed, preedit: '', after: text.after };
}
