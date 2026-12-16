import { describe, expect, it } from 'vitest';
import { shortcutLabel } from './shortcut';

describe('shortcutLabel', () => {
  it('shows modifiers and keys the way the guidance writes them', () => {
    expect(shortcutLabel('cmd+space')).toBe('⌘+Space');
    expect(shortcutLabel('Ctrl + Option + t')).toBe('Ctrl+Option+T');
    expect(shortcutLabel('command+shift+return')).toBe('⌘+Shift+Enter');
  });
});
