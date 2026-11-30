import { describe, expect, it } from 'vitest';
import { addFiles, chatPrompt, describeContext, type ChatContext } from './context';

function context(overrides: Partial<ChatContext> = {}): ChatContext {
  return { editor: { text: '下書き', selection: '' }, text: '', files: [], ...overrides };
}

describe('chatPrompt', () => {
  it('sends the request apart from the editor content', () => {
    // Arrange
    const shared = context({ editor: { text: '一行目\n"引用"', selection: '一行目' } });

    // Act
    const message = JSON.parse(chatPrompt('英語にして', shared, null));

    // Assert
    expect(message).toEqual({ request: '英語にして', editor: { text: '一行目\n"引用"', selection: '一行目' } });
  });

  it('does not repeat the parts the AI already has', () => {
    // Arrange
    const first = context({ text: '用語集', files: ['/tmp/a.md'] });

    // Act
    const message = JSON.parse(chatPrompt('続けて', { ...first, files: [...first.files] }, first));

    // Assert
    expect(message).toEqual({ request: '続けて', editor: 'unchanged', context_text: 'unchanged', files: 'unchanged' });
  });

  it('sends a part again once it changes', () => {
    const previous = context({ text: '用語集', files: ['/tmp/a.md'] });
    const edited = context({ editor: { text: '書き直した', selection: '' }, text: '用語集', files: ['/tmp/b.md'] });

    const message = JSON.parse(chatPrompt('どう?', edited, previous));

    expect(message.editor).toEqual({ text: '書き直した', selection: '' });
    expect(message.context_text).toBe('unchanged');
    expect(message.files).toEqual(['/tmp/b.md']);
  });

  it('tells the AI when a selection is made in an unchanged text', () => {
    const previous = context();
    const selected = context({ editor: { text: '下書き', selection: '下書' } });

    const message = JSON.parse(chatPrompt('ここを直して', selected, previous));

    expect(message.editor).toEqual({ text: '下書き', selection: '下書' });
  });

  it('says so when the editor is not shared, instead of leaving it out', () => {
    const message = JSON.parse(chatPrompt('質問', context({ editor: null }), context()));

    expect(message.editor).toBe('not shared');
  });

  it('tells the AI that attached context was removed', () => {
    const previous = context({ text: '用語集', files: ['/tmp/a.md'] });

    const message = JSON.parse(chatPrompt('質問', context(), previous));

    expect(message.context_text).toBe('');
    expect(message.files).toEqual([]);
  });

  it('leaves out attachments that were never used', () => {
    const message = JSON.parse(chatPrompt('質問', context(), context()));

    expect(Object.keys(message)).toEqual(['request', 'editor']);
  });
});

describe('describeContext', () => {
  it('counts characters, not UTF-16 units', () => {
    const shared = context({ editor: { text: '𠮷野家😀', selection: '😀' }, files: ['/a', '/b'] });

    expect(describeContext(shared)).toBe('渡したコンテクスト: エディター 4 字 (選択 1 字)、ファイル 2 件');
  });

  it('says when nothing is shared', () => {
    expect(describeContext(context({ editor: null }))).toBe('コンテクストなし');
  });
});

describe('addFiles', () => {
  it('keeps one entry per path, in the order they were dropped', () => {
    expect(addFiles(['/a'], ['/b', '/a', '', '/c'])).toEqual(['/a', '/b', '/c']);
  });
});
