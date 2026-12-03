import { describe, expect, it } from 'vitest';
import { builtLine, zoneName } from './built';

describe('builtLine', () => {
  it('writes the local date and time to the minute, then the zone the OS gave', () => {
    // Arrange: ローカルの値で作るので、テストを動かすマシンのタイムゾーンに関係なく同じ結果になる。
    const built = new Date(2026, 11, 3, 10, 20, 59);

    // Act
    const line = builtLine(built, 'JST');

    // Assert
    expect(line).toBe('(2026-12-03 10:20 JST)');
  });

  it('pads the month, day, hour and minute', () => {
    // Arrange
    const built = new Date(2027, 0, 5, 9, 7);

    // Act
    const line = builtLine(built, 'PST');

    // Assert
    expect(line).toBe('(2027-01-05 09:07 PST)');
  });

  it("falls back to the WebView's name for the zone when the OS gave none", () => {
    // Arrange
    const built = new Date(2026, 11, 3, 10, 20);

    // Act
    const [missing, empty] = [builtLine(built, null), builtLine(built, '')];

    // Assert
    expect(zoneName(built)).not.toBe('');
    expect(missing).toBe(`(2026-12-03 10:20 ${zoneName(built)})`);
    expect(empty).toBe(missing);
  });
});
