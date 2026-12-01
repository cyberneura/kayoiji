import { describe, expect, it } from 'vitest';
import { droppedPathsText, isOnChat } from './drop';

describe('droppedPathsText', () => {
  it('wraps a dropped file path', () => {
    // Arrange
    const paths = ['/Users/me/Documents/memo.md'];

    // Act
    const text = droppedPathsText(paths);

    // Assert
    expect(text).toBe('[@/Users/me/Documents/memo.md]');
  });

  it('puts each of several files on its own line', () => {
    // Arrange
    const paths = ['/tmp/a.png', '/Users/me/b c.txt'];

    // Act
    const text = droppedPathsText(paths);

    // Assert
    expect(text).toBe('[@/tmp/a.png]\n[@/Users/me/b c.txt]');
  });

  it('returns nothing when no files are dropped', () => {
    expect(droppedPathsText([])).toBe('');
  });
});

describe('isOnChat', () => {
  /** closest だけを持つ要素の代わり。祖先の印を、渡したセレクターで探す。 */
  function element(insideChat: boolean): Element {
    return {
      closest: (selector: string) => (insideChat && selector === '[data-annotate="chat"]' ? ({} as Element) : null)
    } as unknown as Element;
  }

  it('is true for an element inside the chat pane', () => {
    expect(isOnChat(element(true))).toBe(true);
  });

  it('is false for an element outside the chat pane', () => {
    expect(isOnChat(element(false))).toBe(false);
  });

  it('is false when nothing is under the drop point', () => {
    expect(isOnChat(null)).toBe(false);
  });
});
