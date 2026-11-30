import { describe, expect, it } from 'vitest';
import { codeBlockText } from './insert';

describe('codeBlockText', () => {
  it('removes only the line break added by the Markdown renderer', () => {
    expect(codeBlockText('一行目\n\n三行目\n')).toBe('一行目\n\n三行目');
    expect(codeBlockText('末尾が空行\n\n')).toBe('末尾が空行\n');
  });

  it('normalizes line endings', () => {
    expect(codeBlockText('a\r\nb\rc\r\n')).toBe('a\nb\nc');
  });
});
