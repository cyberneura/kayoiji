/** チャットの欄の要素に付けてある印。ドロップした場所がチャットかどうかの判定に使う。 */
const CHAT_SELECTOR = '[data-annotate="chat"]';

/** テキストパッドにドロップされたファイルを、エディターに入れる文字列にする。1 行に 1 ファイル。 */
export function droppedPathsText(paths: readonly string[]): string {
  return paths.map((path) => `[@${path}]`).join('\n');
}

/**
 * ドロップした位置の要素。Tauri の DragDropEvent の位置は `PhysicalPosition` という型だが、macOS (wry の WKWebView) では
 * AppKit のポイント、つまり CSS ピクセルのまま届くので、devicePixelRatio で割らない。テキストパッドは macOS だけで動く。
 */
export function dropTarget(position: { x: number; y: number }, root: Document = document): Element | null {
  return root.elementFromPoint(position.x, position.y);
}

/** ドロップした場所がチャットの欄の上か。チャットを閉じている間は欄が隠れているので、いつも false になる。 */
export function isOnChat(target: Element | null): boolean {
  return target?.closest(CHAT_SELECTOR) != null;
}
