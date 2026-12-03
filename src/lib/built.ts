/** About に出すビルド日時の整形。 */

function pad(value: number): string {
  return String(value).padStart(2, '0');
}

/**
 * WebView が持つ、`date` の時点でのローカルのタイムゾーンの短い名前。略称になるのは表示言語に略称がある時だけで
 * (英語なら `PST`)、それ以外は時差になる (`GMT+9`)。OS から略称を得られなかった時の代わりに使う。
 */
export function zoneName(date: Date): string {
  const parts = new Intl.DateTimeFormat(undefined, { timeZoneName: 'short' }).formatToParts(date);
  return parts.find((part) => part.type === 'timeZoneName')?.value ?? '';
}

/**
 * `(2026-12-03 10:20 JST)` の形にする。`date` をこのマシンのタイムゾーンで分まで書き、`zone` (アプリが OS から
 * 得た略称) を添える。`zone` が無ければ WebView の名前で補う。
 */
export function builtLine(date: Date, zone: string | null): string {
  const day = `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  const time = `${pad(date.getHours())}:${pad(date.getMinutes())}`;
  return `(${[day, time, zone || zoneName(date)].filter((part) => part !== '').join(' ')})`;
}
