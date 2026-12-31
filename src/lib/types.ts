/**
 * `emoji` は絵文字モード。`View.candidates` が一覧の絵文字、`View.emoji` がそのほかの内容。
 * `menu` はかよいじメニュー。`View.candidates` が項目 (取り消した入力の言い直しの候補と、最後に確定した入力のかな)。
 */
export type Mode = 'direct' | 'composing' | 'converting' | 'emoji' | 'menu';

/**
 * `japanese` はすべての打鍵を日本語として入力する。
 * `direct` は、入力モードを切り替えるキー以外の打鍵をそのまま通す。
 */
export type InputMode = 'japanese' | 'direct';

/** 候補ウインドウに表示する内容。Rust 側の `kayoiji_core::engine::View` と同じ形。 */
export interface View {
  input_mode: InputMode;
  mode: Mode;
  reading: string;
  /** かなの入力中 (`composing`) は、読みが前方一致する補完。 */
  candidates: string[];
  /** 補完は、Tab で選び始めるまで `null`。 */
  selected: number | null;
  /** 変換中の `candidates` のそれぞれを、学習で覚えているかどうか。絞り込み中とほかの状態では空。 */
  learned: boolean[];
  /** かよいじメニューの `candidates` の中で、選ぶとかなの入力に戻る項目 (最後に確定した入力) の位置。 */
  recall: number | null;
  page: number;
  page_count: number;
  emoji: EmojiView | null;
  /** 変換中の文節ごとの表記。文節を打ち直している間は、打っているかなを含む、文節ごとの表示。 */
  segments: string[];
  /** `segments` の中で、候補を選んでいる (または打ち直している) 文節。 */
  focus: number | null;
  /** 絞り込み中の読み (かな)。絞り込んでいなければ null。 */
  narrowing: string | null;
  /** かなの入力中に区切りを付けた時の、ここまでの読みを変換した結果 (文節ごとの表記)。区切りが無ければ空。 */
  live: string[];
  /** 「かな」で付けた区切りがあるので、確定すると、かなではなく `live` のとおりに入る。 */
  commits_live: boolean;
  /** `live` の文節を選んで打ち直している。`segments` と `focus` に、その文節を出す。 */
  retyping: boolean;
  /** 入力の番号。別の入力になると変わる。 */
  composition: number;
}

/** 絵文字モードの内容。Rust 側の `kayoiji_core::emoji_search::EmojiView` と同じ形。 */
export interface EmojiView {
  /** 打っている検索語 (かな)。 */
  query: string;
  groups: string[];
  /** 一覧を見ているグループ。検索している間は null。 */
  group: number | null;
  /** 一覧の 1 行に並べる数。 */
  columns: number;
  /** 選んでいる絵文字の名前。 */
  name: string;
  /** 肌の色の違いを出している時の、基本の絵文字と色違い。 */
  variants: string[];
  variant: number | null;
}

export interface Settings {
  /** かなの入力中に打鍵が止まった所を、文節の区切りの手がかりにする。 */
  pause_marks: boolean;
  /** 何も入力していない時に英語を打ち始めたら (大文字、英語が続く記号、スペース)、直接入力に切り替える。 */
  leave_japanese_for_english: boolean;
  /** 入力中にテキストパッドを開くキー (`cmd+space` など)。 */
  textpad_shortcut: string;
  /** 入力中にカタカナにするキー。空なら使わない。 */
  katakana_shortcut: string;
  /** 入力中にひらがなにするキー。空なら使わない。 */
  hiragana_shortcut: string;
  /** 入力中に、候補を記号・絵文字・顔文字だけにするキー。空なら使わない。 */
  symbols_shortcut: string;
  /** 変換の先頭の候補を、言語モデルで選び直す。モデルは、利用者が別にダウンロードする。 */
  neural_conversion: boolean;
  /** 確定した変換を学習に記録する。無効の間も、覚えている候補は変換に使う。 */
  learning: boolean;
  /** かなの入力中に、登録した語と覚えた語から、読みが前方一致するものを候補に出す。 */
  completions: boolean;
  /** ほかのアプリがセキュア入力をオンにしたままで、日本語入力に切り替えられない間、画面に知らせる。 */
  secure_input_notice: boolean;
}

/** 変換の先頭の候補を選び直す言語モデルのファイルの状態。 */
export type NeuralModel =
  | { state: 'missing' }
  | { state: 'downloading'; bytes: number }
  | { state: 'ready' }
  | { state: 'failed'; message: string };

export interface NeuralStatus {
  model: NeuralModel;
  /** 補助プロセスがモデルを読み込んで、先頭の候補を選び直しているかどうか。 */
  running: boolean;
  name: string;
  license: string;
  page: string;
  /** モデルのファイルの大きさ (バイト)。 */
  size: number;
  path: string;
}

export interface AppStatus {
  settings: Settings;
  /** OS の入力メソッドとして動いているかどうか。 */
  input_method_running: boolean;
  version: string;
  /** ビルドした時刻 (UNIX 時間の秒)。 */
  built_at: number;
  /** その時刻でのこのマシンのタイムゾーンの略称 (`JST`)。OS が持っていなければ null。 */
  built_zone: string | null;
  /** 起動時に読めなかった利用者のファイルと、その理由。 */
  warnings: string[];
  neural: NeuralStatus;
}

/** テキストパッドを開いてから閉じるまで。Rust 側の `TextpadSession` と同じ形。 */
export interface TextpadSession {
  /** 入力メソッドが開くたびに付ける番号。閉じる時に送り返す。 */
  request: number;
  /** 内容の控えの ID。 */
  id: string;
  /** 開いた時に入力中だった文字列。 */
  seed: string;
}

/** テキストパッドの内容の控え。Rust 側の `textpad::Entry` と同じ形。 */
export interface TextpadEntry {
  id: string;
  /** 最後に書き込んだ時刻 (UNIX 時間のミリ秒)。 */
  modified_ms: number;
  preview: string;
}

/** 登録した語の品詞。Rust 側の `user_dictionary::PartOfSpeech` の名前と同じ。 */
export const PARTS_OF_SPEECH = ['名詞', '固有名詞', '人名', '地名', '名詞サ変', '短縮よみ'] as const;

/** 利用者が登録した語。Rust 側の `user_dictionary::UserWord` と同じ形。 */
export interface UserWord {
  reading: string;
  surface: string;
  pos: (typeof PARTS_OF_SPEECH)[number];
  comment: string;
}

/** ファイルの中の、読めずに飛ばした行。 */
export interface DictionaryProblem {
  line: number;
  reason: string;
}

export interface DictionaryListing {
  words: UserWord[];
  problems: DictionaryProblem[];
  path: string;
}

export interface DictionaryImport {
  added: number;
  /** もう登録してあったので足さなかった数。 */
  known: number;
  /** 知らない品詞だったので、名詞にした語の数。 */
  treated_as_noun: number;
  problems: DictionaryProblem[];
}
