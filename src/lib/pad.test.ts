import { describe, expect, it } from 'vitest';
import {
  adoptNativeEdit,
  applyOutput,
  commitPreedit,
  keyFromEvent,
  preeditSelection,
  type KeyInfo,
  type PadText
} from './pad';

function event(key: string, modifiers: Partial<KeyInfo> = {}): KeyInfo {
  return {
    key,
    code: '',
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    repeat: false,
    ...modifiers
  };
}

const empty: PadText = { before: '', preedit: '', after: '' };

describe('keyFromEvent', () => {
  it('maps characters and editing keys', () => {
    expect(keyFromEvent(event('a'), 'direct')).toEqual({ type: 'char', value: 'a' });
    expect(keyFromEvent(event('A', { shiftKey: true }), 'direct')).toEqual({ type: 'char', value: 'A' });
    expect(keyFromEvent(event(' '), 'direct')).toEqual({ type: 'space' });
    expect(keyFromEvent(event('Enter'), 'composing')).toEqual({ type: 'enter' });
    expect(keyFromEvent(event('Backspace'), 'composing')).toEqual({ type: 'backspace' });
    expect(keyFromEvent(event('Escape'), 'composing')).toEqual({ type: 'escape' });
  });

  it('maps the language shortcuts', () => {
    expect(keyFromEvent(event('j', { ctrlKey: true }), 'direct')).toBeNull();
    expect(keyFromEvent(event(';', { ctrlKey: true }), 'composing')).toEqual({ type: 'force_english' });
    expect(keyFromEvent(event('k', { ctrlKey: true }), 'composing')).toEqual({ type: 'katakana' });
    expect(keyFromEvent(event('F10'), 'composing')).toEqual({ type: 'force_english' });
  });

  it('maps the conversion shortcuts only while typing', () => {
    const command = { metaKey: true };
    expect(keyFromEvent(event('i', command), 'composing')).toEqual({ type: 'katakana' });
    expect(keyFromEvent(event('u', command), 'converting')).toEqual({ type: 'hiragana' });
    expect(keyFromEvent(event('o', command), 'converting')).toEqual({ type: 'symbols' });
    expect(keyFromEvent(event('o', command), 'direct')).toBeNull();
    expect(keyFromEvent(event('o', { metaKey: true, shiftKey: true }), 'converting')).toBeNull();
  });

  it('leaves shortcuts and named keys to the text area', () => {
    expect(keyFromEvent(event('c', { metaKey: true }), 'composing')).toBeNull();
    expect(keyFromEvent(event('a', { altKey: true }), 'direct')).toBeNull();
    expect(keyFromEvent(event('c', { ctrlKey: true }), 'direct')).toBeNull();
    expect(keyFromEvent(event('Shift'), 'direct')).toBeNull();
    expect(keyFromEvent(event('ArrowLeft'), 'direct')).toBeNull();
  });

  it('maps the conversion keys by their physical position', () => {
    expect(keyFromEvent(event('Convert', { code: 'Convert' }), 'direct')).toEqual({ type: 'henkan' });
    expect(keyFromEvent(event('KanaMode', { code: 'Lang1' }), 'direct')).toEqual({ type: 'henkan' });
    expect(keyFromEvent(event('NonConvert', { code: 'NonConvert' }), 'composing')).toEqual({
      type: 'muhenkan'
    });
    expect(keyFromEvent(event('Eisu', { code: 'Lang2' }), 'composing')).toEqual({ type: 'muhenkan' });
  });

  it('sends the arrow keys to the engine only during Japanese input', () => {
    expect(keyFromEvent(event('ArrowDown'), 'converting')).toEqual({ type: 'down' });
    expect(keyFromEvent(event('ArrowUp'), 'converting')).toEqual({ type: 'up' });
    expect(keyFromEvent(event('ArrowLeft'), 'converting')).toEqual({ type: 'left' });
    expect(keyFromEvent(event('ArrowRight'), 'composing')).toEqual({ type: 'right' });
    expect(keyFromEvent(event('ArrowLeft', { shiftKey: true }), 'converting')).toEqual({
      type: 'shift_left'
    });
    expect(keyFromEvent(event('ArrowRight', { shiftKey: true }), 'converting')).toEqual({
      type: 'shift_right'
    });
    expect(keyFromEvent(event('ArrowDown'), 'direct')).toBeNull();
    expect(keyFromEvent(event(' ', { shiftKey: true }), 'converting')).toEqual({ type: 'up' });
    expect(keyFromEvent(event(' ', { shiftKey: true }), 'direct')).toEqual({ type: 'space' });
  });

  it('sends the kana key to the engine in every state', () => {
    // Arrange
    const modes = ['direct', 'composing', 'converting', 'emoji', 'menu'] as const;

    // Act
    const keys = modes.map((mode) => keyFromEvent(event('KanaMode', { code: 'Lang1' }), mode));
    const withShift = keyFromEvent(event('KanaMode', { code: 'Lang1', shiftKey: true }), 'composing');

    // Assert
    expect(keys).toEqual(modes.map(() => ({ type: 'henkan' })));
    expect(withShift).toEqual({ type: 'henkan' });
  });

  it('sends the keys that operate the Kayoiji menu to the engine', () => {
    // Act
    const down = keyFromEvent(event('ArrowDown'), 'menu');
    const up = keyFromEvent(event('ArrowUp'), 'menu');
    const digit = keyFromEvent(event('2'), 'menu');
    const enter = keyFromEvent(event('Enter'), 'menu');
    const escape = keyFromEvent(event('Escape'), 'menu');

    // Assert
    expect(down).toEqual({ type: 'down' });
    expect(up).toEqual({ type: 'up' });
    expect(digit).toEqual({ type: 'char', value: '2' });
    expect(enter).toEqual({ type: 'enter' });
    expect(escape).toEqual({ type: 'escape' });
  });

  it('does not treat a held letter as a word outside a composition', () => {
    expect(keyFromEvent(event('a', { repeat: true }), 'direct')).toBeNull();
    expect(keyFromEvent(event('a', { repeat: true }), 'composing')).toEqual({ type: 'char', value: 'a' });
  });
});

describe('adoptNativeEdit', () => {
  it('keeps the text when the textarea shows what was rendered', () => {
    const text: PadText = { before: 'ab', preedit: 'にほん', after: 'z' };
    expect(adoptNativeEdit(text, 'abにほんz', 2, 5)).toBe(text);
  });

  it('continues from a paste made while a response was pending', () => {
    // 'c' の応答を待つ間に、"ab" の後ろへ "XYZ" を貼り付けた。
    const text: PadText = { before: 'ab', preedit: '', after: '' };
    const passed = { consumed: false, commit: '', preedit: '', focus: null, caret: null };

    const adopted = adoptNativeEdit(text, 'abXYZ', 5, 5);

    expect(adopted).toEqual({ before: 'abXYZ', preedit: '', after: '' });
    // 応答を適用しても、貼り付けた文字列は残る。
    expect(applyOutput(adopted, passed, { type: 'char', value: 'c' }).before).toBe('abXYZc');
  });
});

describe('applyOutput', () => {
  it('shows undetermined letters as preedit without committing', () => {
    const output = { consumed: true, commit: '', preedit: 'tato', focus: null, caret: null };
    expect(applyOutput(empty, output, { type: 'char', value: 'o' })).toEqual({
      before: '',
      preedit: 'tato',
      after: ''
    });
  });

  it('commits text and then types the key that was not consumed', () => {
    // "kore" を英語として確定し、空白はそのまま入力する。
    const text: PadText = { before: 'a ', preedit: 'kore', after: 'z' };
    const output = { consumed: false, commit: 'kore', preedit: '', focus: null, caret: null };
    expect(applyOutput(text, output, { type: 'space' })).toEqual({
      before: 'a kore ',
      preedit: '',
      after: 'z'
    });
  });

  it('types the key itself when the engine passes it through', () => {
    const passed = { consumed: false, commit: '', preedit: '', focus: null, caret: null };
    const text: PadText = { before: 'ab', preedit: '', after: '' };
    expect(applyOutput(text, passed, { type: 'char', value: 'c' }).before).toBe('abc');
    expect(applyOutput(text, passed, { type: 'enter' }).before).toBe('ab\n');
    expect(applyOutput(text, passed, { type: 'backspace' }).before).toBe('a');
    expect(applyOutput(text, passed, { type: 'escape' }).before).toBe('ab');
  });

  it('commits the chosen menu item at the caret without a preedit', () => {
    // Arrange
    const text: PadText = { before: 'これは', preedit: '', after: 'です' };
    const output = { consumed: true, commit: '簡単', preedit: '', focus: null, caret: null };

    // Act
    const applied = applyOutput(text, output, { type: 'enter' });

    // Assert
    expect(applied).toEqual({ before: 'これは簡単', preedit: '', after: 'です' });
  });

  it('counts surrogate pairs as one character', () => {
    const text: PadText = { before: 'a𠮷', preedit: '', after: '' };
    const passed = { consumed: false, commit: '', preedit: '', focus: null, caret: null };
    expect(applyOutput(text, passed, { type: 'backspace' }).before).toBe('a');
  });
});

describe('preeditSelection', () => {
  it('covers the whole preedit while composing', () => {
    expect(preeditSelection({ before: 'ab', preedit: 'たとえ', after: '' }, null)).toEqual([2, 5]);
  });

  it('covers only the focused segment while converting', () => {
    // 「今日は晴れ」のうち、3 文字目からの 2 文字。
    const text: PadText = { before: 'x', preedit: '今日は晴れ', after: '' };
    expect(preeditSelection(text, [3, 2])).toEqual([4, 6]);
  });

  it('counts positions in UTF-16 units for the text area', () => {
    // 「𠮷」は UTF-16 で 2 単位。
    const text: PadText = { before: '', preedit: '𠮷野は', after: '' };
    expect(preeditSelection(text, [1, 2])).toEqual([2, 4]);
  });
});

describe('preeditSelection while typing a clause again', () => {
  it('puts the caret after the kana being typed instead of selecting them', () => {
    // Arrange: 「今日は」「はれ」「です」のうち、まん中の文節を打ち直している。
    const text: PadText = { before: 'x', preedit: '今日ははれです', after: 'y' };

    // Act
    const selection = preeditSelection(text, [3, 2], 5);

    // Assert
    expect(selection).toEqual([6, 6]);
  });

  it('counts the caret in UTF-16 units', () => {
    // Arrange: 「𠮷」は UTF-16 で 2 単位。
    const text: PadText = { before: '', preedit: '𠮷野はで', after: '' };

    // Act
    const selection = preeditSelection(text, [2, 1], 3);

    // Assert
    expect(selection).toEqual([4, 4]);
  });

  it('keeps the caret at the start of an emptied clause', () => {
    // Arrange: 打ち直す文節のかなを全部消した。
    const text: PadText = { before: 'ab', preedit: '今日はです', after: '' };

    // Act
    const selection = preeditSelection(text, [3, 0], 3);

    // Assert
    expect(selection).toEqual([5, 5]);
  });
});

describe('commitPreedit', () => {
  it('replaces the preedit with what the engine committed', () => {
    // Arrange: 「晴れ」を打ち直し始めて何も打っていないので、表示は「今日は」だけ
    const text = { before: 'a', preedit: '今日は', after: 'b' };

    // Act
    const committed = commitPreedit(text, '今日は晴れ');

    // Assert
    expect(committed).toEqual({ before: 'a今日は晴れ', preedit: '', after: 'b' });
  });
});
