const NAMES: Record<string, string> = {
  cmd: 'Cmd',
  command: 'Cmd',
  shift: 'Shift',
  opt: 'Option',
  option: 'Option',
  alt: 'Option',
  ctrl: 'Ctrl',
  control: 'Ctrl',
  space: 'Space',
  return: 'Enter',
  enter: 'Enter'
};

/** 設定のキーの組み合わせ (`cmd+space`) を、案内に出す形 (`Cmd+Space`) にする。 */
export function shortcutLabel(shortcut: string): string {
  return shortcut
    .split('+')
    .map((part) => part.trim().toLowerCase())
    .map((part) => NAMES[part] ?? part.toUpperCase())
    .join('+');
}
