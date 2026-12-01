// テキストパッドのチャットの会話。AI のプロセスの起動と終了、送信、許可や質問への返事を受け持つ。
// 画面 (ChatPane.svelte) は、ここの状態を表示して操作を呼ぶだけ。
import { createProtocol } from './agents';
import type {
  ChatHost,
  ChatProtocol,
  Item,
  PermissionDecision,
  PermissionItem,
  QuestionItem
} from '$ai-chat/types.ts';
import { chatPrompt, describeContext, INSTRUCTIONS, type ChatContext } from './context';
import { createFmProtocol, type FmProtocol } from '$ai-chat/fm.ts';

export type Provider = 'claude' | 'codex' | 'fm';

export const PROVIDERS: { value: Provider; label: string }[] = [
  { value: 'claude', label: 'Claude Code' },
  { value: 'codex', label: 'Codex' },
  { value: 'fm', label: 'fm (Apple)' }
];

export function isProvider(value: unknown): value is Provider {
  return PROVIDERS.some((provider) => provider.value === value);
}

/** モデルを選べる AI。fm のモデルは 1 つしか無い。 */
export type ModelProvider = Exclude<Provider, 'fm'>;

/** 初めに選ばれているモデル。空にすると、それぞれの CLI の既定のモデルになる。 */
export const DEFAULT_MODELS: Record<ModelProvider, string> = {
  claude: 'claude-sonnet-5-5',
  codex: 'gpt-6.2-sol'
};

/** モデルの入力欄に出す候補。ここに無い名前も入力できる。 */
export const MODEL_SUGGESTIONS: Record<ModelProvider, string[]> = {
  claude: ['claude-sonnet-5-5', 'claude-haiku-5-5', 'claude-opus-5-5', 'claude-fable-5-2'],
  codex: ['gpt-6.2-sol']
};

/** Rust の `agent` のコマンドへの口。テストでは差し替える。 */
export interface AgentIo {
  reset(): Promise<{ highestId: number; generation: number; cwd: string }>;
  start(
    id: number,
    generation: number,
    agent: ModelProvider,
    instructions: string,
    model: string,
    inherit: boolean
  ): Promise<void>;
  respond(id: number, generation: number, conversation: number, prompt: string, instructions: string): Promise<void>;
  write(id: number, line: string): Promise<void>;
  stop(id: number, generation: number): Promise<void>;
}

// Codex は、読むだけのサンドボックスで動かす。起動するフォルダーにはテキストパッドの控えがあるので、
// 書き換えさせない。承認の方針を never にして、サンドボックスの外での実行を求めさせない。求めさせると、
// 画面で承認したコマンドはサンドボックスの外で動き、控えも書き換えられる。
const CODEX_THREAD = { sandbox: 'read-only', approvalPolicy: 'never', developerInstructions: INSTRUCTIONS };

export class Chat {
  provider = $state<Provider>('claude');
  /** AI ごとのモデル。空なら CLI の既定。 */
  models = $state<Record<ModelProvider, string>>({ ...DEFAULT_MODELS });
  /**
   * Claude Code と Codex に、利用者のふだんの設定 (MCP サーバー、フック、許可ルール、スキル) を読ませるか。
   * 既定は読ませない。読ませると、それらはサンドボックスの外で動くので、控えのフォルダーを守り切れない。
   */
  inherit = $state(false);
  items = $state<Item[]>([]);
  /** メッセージを受け付けられる。 */
  ready = $state(false);
  /** 答えている途中。 */
  busy = $state(false);
  starting = $state(false);
  /** 利用枠の表示 (例: "5h 25% · 7d 43%")。 */
  usage = $state('');
  /** AI を起動したフォルダー。 */
  cwd = $state('');
  /** 会話が増えたり伸びたりするたびに進む。会話の末尾への自動スクロールが見る。 */
  revision = $state(0);

  private readonly io: AgentIo;
  private generation = 0;
  private nextId = 0;
  private opened = false;
  private initializing: Promise<void> | null = null;
  /** 送った回数。止める操作を、押した時のターンに結び付ける。 */
  private turns = 0;
  /** 今の会話の番号。Claude Code と Codex ではプロセスの ID、fm では会話の記録の番号。 */
  private conversation: number | null = null;
  /** fm が答えている途中のプロセスの ID。 */
  private turn: number | null = null;
  /** 会話を止めた。止めた後に届いた出力は捨てる。 */
  private stopped = false;
  private protocol: ChatProtocol | null = null;
  private fm: FmProtocol | null = null;
  private sessionId: string | null = null;
  /** この会話で AI が受け取ったコンテクスト。同じ内容を送り直さないために覚える。 */
  private sent: ChatContext | null = null;
  /** 送っている途中のコンテクスト。AI が受け取ったら `sent` にする。 */
  private sending: ChatContext | null = null;

  constructor(io: AgentIo) {
    this.io = io;
  }

  /**
   * 画面を読み込んだ時に呼ぶ。前の画面が起動した AI が残っていれば、Rust の側が終わらせる。
   * 番号と世代は、ここで Rust から受け取る。受け取る前に AI を起動すると、Rust に断られる。
   */
  init(): Promise<void> {
    this.initializing ??= this.io
      .reset()
      .then((reset) => {
        this.nextId = reset.highestId;
        this.generation = reset.generation;
        this.cwd = reset.cwd;
      })
      .catch((cause) => {
        this.initializing = null;
        throw cause;
      });
    return this.initializing;
  }

  /** チャットを開いた時に呼ぶ。初めて開いた時に AI を起動する。 */
  async open(): Promise<void> {
    if (this.opened) return;
    this.opened = true;
    // 初期化を待つ間も「起動中」にして、始め直しや AI の切り替えを受け付けない。
    this.starting = true;
    try {
      await this.init();
    } catch (cause) {
      this.opened = false;
      this.starting = false;
      this.note(String(cause), true);
      return;
    }
    await this.launch(null);
  }

  /** ふだんの設定を読ませるかを変える。会話は、その設定で始め直す。 */
  async setInherit(inherit: boolean): Promise<void> {
    if (inherit === this.inherit || this.starting) return;
    this.inherit = inherit;
    if (this.opened && this.provider !== 'fm') await this.restart();
  }

  /** 今の AI のモデルを変える。会話は、そのモデルで始め直す。 */
  async setModel(model: string): Promise<void> {
    const provider = this.provider;
    if (provider === 'fm' || this.starting) return;
    const next = model.trim();
    if (next === this.models[provider]) return;
    this.models[provider] = next;
    if (this.opened) await this.restart();
  }

  async setProvider(provider: Provider): Promise<void> {
    // 起動の途中では切り替えない (起動し直しを受け付けないので、表示と中身が食い違う)。
    if (provider === this.provider || this.starting) return;
    this.provider = provider;
    if (this.opened) await this.restart();
  }

  /** 会話を捨てて始め直す。`resume` があれば、その会話の続きとしてプロセスだけを起動し直す。 */
  async restart(resume: string | null = null): Promise<void> {
    if (this.starting) return;
    this.starting = true;
    try {
      // 初期化に失敗していたら、起動しない (AI の出力を受け取れないまま、応答を待ち続けることになる)。
      await this.init();
    } catch (cause) {
      this.starting = false;
      this.note(String(cause), true);
      return;
    }
    this.stopped = true;
    this.ready = false;
    this.busy = false;
    const running = [this.conversation, this.turn].filter((id): id is number => id !== null);
    this.conversation = null;
    this.turn = null;
    try {
      // fm の会話の番号はプロセスの ID ではないが、無い ID を止めても何も起きない。
      for (const id of running) await this.io.stop(id, this.generation);
    } catch (cause) {
      this.starting = false;
      this.note(String(cause), true);
      return;
    }
    if (!resume) {
      this.items = [];
      this.usage = '';
      this.sessionId = null;
      this.sent = null;
    }
    // 会話を残して起動し直す時は、返事を待っていた許可と質問を無効にする。新しいプロセスは要求の番号を
    // 初めから付け直すので、残したカードを押すと、同じ番号の別の操作への返事になる。
    for (const item of this.items) {
      if (item.kind === 'permission' && !item.decision) item.decision = 'deny';
      if (item.kind === 'question' && !item.decision) item.decision = 'declined';
    }
    this.sending = null;
    await this.launch(resume);
  }

  /** 1 通を送る。受け付けたら true。答えは `items` に届く。 */
  send(request: string, context: ChatContext): boolean {
    if (!this.ready || this.busy || !this.protocol) return false;
    this.items.push({ kind: 'user', text: request });
    this.note(describeContext(context));
    this.busy = true;
    this.turns++;
    this.sending = context;
    void this.protocol.send(chatPrompt(request, context, this.sent));
    return true;
  }

  async interrupt(): Promise<void> {
    const protocol = this.protocol;
    const turn = this.turns;
    // 待っている間にターンが終わって次のターンが始まっていたら、次のターンは止めない。
    const live = () => !this.stopped && this.protocol === protocol && this.turns === turn && this.busy;
    if (!protocol || !live()) return;
    // 返事を待っている許可や質問は、断ってから止める。
    for (const item of this.items) {
      if (!live()) return;
      if (item.kind === 'permission' && !item.decision) await this.respondPermission(item, 'deny');
      if (item.kind === 'question' && !item.decision) await this.answerQuestion(item, null);
    }
    if (!live()) return;
    const interrupted = await protocol.interrupt();
    if (live() && !interrupted) this.note('止められませんでした。「新しいチャット」で AI を終わらせてください。', true);
  }

  async respondPermission(item: PermissionItem, decision: PermissionDecision): Promise<void> {
    if (this.stopped || !this.protocol || !this.items.includes(item) || item.decision) return;
    const protocol = this.protocol;
    // 送る前に決める。2 度押しても 2 度送らない。送れなかった時は、エンジンが未決に戻す。
    item.decision = decision;
    await protocol.respondPermission(item, decision);
    // 送っている間に起動し直していたら、エンジンは「送れなかった」として未決に戻す。そのカードは前のプロセスの
    // ものなので、押せるままにしない (新しいプロセスの、同じ番号の別の要求への返事になる)。
    if (this.protocol !== protocol && !item.decision) item.decision = 'deny';
  }

  /** 質問に答える。`answers` は質問文 → 答え。null は答えずに断る。 */
  async answerQuestion(item: QuestionItem, answers: Record<string, string> | null): Promise<void> {
    if (this.stopped || !this.protocol?.answerQuestion || !this.items.includes(item) || item.decision) return;
    const protocol = this.protocol;
    item.decision = answers ? 'answered' : 'declined';
    item.answers = answers ?? {};
    await protocol.answerQuestion?.(item, answers);
    if (this.protocol !== protocol && !item.decision) item.decision = 'declined';
  }

  /**
   * 考えている途中の表示を出すか。閉じられないまま終わった項目 (プロセスの終了) を動かし続けないように、
   * 答えている間の、最後の利用者のメッセージより後の項目だけにする。
   */
  thinking(item: Item): boolean {
    if (item.kind !== 'thinking' || !item.streaming || !this.busy) return false;
    for (let index = this.items.length - 1; index >= 0; index--) {
      if (this.items[index] === item) return true;
      if (this.items[index].kind === 'user') return false;
    }
    return false;
  }

  /** Claude Code か Codex が標準出力に書いた 1 行。 */
  line(id: number, line: string): void {
    if (id !== this.conversation || this.stopped) return;
    try {
      this.protocol?.handleMessage(JSON.parse(line));
    } catch (cause) {
      this.note(`AI の出力を読めませんでした: ${cause}`, true);
    }
    this.revision++;
  }

  /** fm が標準出力に書いた、答えの続き。 */
  chunk(id: number, text: string): void {
    if (id === this.turn) this.fm?.handleChunk(text);
  }

  stderr(id: number, line: string): void {
    if (id === this.turn || (id === this.conversation && !this.stopped)) this.note(line, true);
  }

  exit(id: number, code: number | null): void {
    if (id === this.turn) {
      this.turn = null;
      this.fm?.handleExit(code);
      return;
    }
    if (id !== this.conversation || this.stopped) return;
    this.ready = false;
    this.busy = false;
    this.stopped = true;
    this.note(`AI が終了しました (終了コード ${code ?? '不明'})。「新しいチャット」でつなぎ直せます。`, true);
  }

  private note(text: string, error = false): void {
    this.items.push({ kind: 'note', text, level: error ? 'error' : 'info' });
    this.revision++;
  }

  private async launch(resume: string | null): Promise<void> {
    this.starting = true;
    this.ready = false;
    this.stopped = false;
    const id = ++this.nextId;
    this.conversation = id;
    const provider = this.provider;
    // プロセスを起動し直すと番号が変わる。前のプロセスから遅れて届いた呼び出しに、今の状態を書き換えさせない。
    const live = () => this.conversation === id && !this.stopped;
    const chat = this;
    // 書き込みは、頼んだ順に 1 つずつ Rust に渡す。まとめて渡すと、届く順が入れ替わることがある
    // (止める指示より先に、次のメッセージが届くなど)。
    let writing: Promise<unknown> = Promise.resolve();
    const write = async (payload: unknown): Promise<boolean> => {
      if (!live()) return false;
      try {
        await this.io.write(id, JSON.stringify(payload));
        return live();
      } catch (cause) {
        if (live()) {
          this.ready = false;
          this.busy = false;
          this.note(String(cause), true);
        }
        return false;
      }
    };
    const host: ChatHost = {
      // エンジンは、待った後にもここから項目を探して書き換える。前の会話の口には、今の会話の項目を見せない。
      get items() {
        return live() ? chat.items : [];
      },
      push: (item) => {
        if (!live()) return;
        this.items.push(item);
        this.revision++;
      },
      note: (text, level) => {
        if (live()) this.note(text, level === 'error');
      },
      scrollToBottom: () => {
        this.revision++;
      },
      write: (payload) => {
        const written = writing.then(() => write(payload));
        writing = written;
        return written;
      },
      setBusy: (busy) => {
        if (!live()) return;
        this.busy = busy;
        this.revision++;
      },
      turnStarted: () => {
        if (!live() || !this.sending) return;
        this.sent = this.sending;
        this.sending = null;
      },
      setReady: (ready) => {
        if (live()) this.ready = ready;
      },
      setSession: (session) => {
        if (!live()) return;
        this.sessionId = session?.sessionId || null;
        if (session) this.note([session.model, session.detail].filter(Boolean).join(' · '));
      },
      setUsage: (usage) => {
        if (live()) this.usage = usage ?? '';
      },
      setWorkingDirectory: (cwd) => {
        if (live()) this.cwd = cwd;
      },
      setCommands: () => {},
      setModels: () => {},
      clear: () => {
        if (!live()) return;
        this.items = [];
        this.sent = null;
      },
      restart: (message) => {
        if (!live()) return;
        this.note(message);
        void this.restart(this.sessionId);
      },
      interruptFailed: (message) => {
        if (live()) this.note(message, true);
      }
    };

    if (provider === 'fm') {
      this.fm = createFmProtocol(host, {
        respond: async (prompt) => {
          const turn = ++this.nextId;
          this.turn = turn;
          try {
            await this.io.respond(turn, this.generation, id, prompt, INSTRUCTIONS);
            return live();
          } catch (cause) {
            // 起動を待つ間に止めた時は、Rust が起動を断る。それはエラーとして出さない。
            if (live() && this.turn === turn) {
              this.turn = null;
              this.note(
                `${cause}。fm は macOS 27 以降に入っている Apple のコマンドです。無い時は、ほかの AI を選んでください。`,
                true
              );
            }
            return false;
          }
        },
        stop: async () => {
          const turn = this.turn;
          this.turn = null;
          if (turn !== null) await this.io.stop(turn, this.generation);
        }
      });
      this.protocol = this.fm;
      this.fm.start();
      this.starting = false;
      return;
    }

    this.fm = null;
    const model = this.models[provider];
    this.protocol = createProtocol(provider, host, {
      resume,
      // 起動し直した時は、画面に会話が残っている。
      replayHistory: false,
      threadParams: { ...CODEX_THREAD, ...(model ? { model } : {}) },
      // ふだんの設定で動かさない時は、MCP サーバーを止めて起動している。止め損ねたまま会話を始めない。
      requireNoMcpTools: !this.inherit,
      readClaudeSessions: async () => ''
    });
    try {
      await this.io.start(id, this.generation, provider, INSTRUCTIONS, model, this.inherit);
      if (!live()) {
        await this.io.stop(id, this.generation);
        return;
      }
      this.protocol.start();
    } catch (cause) {
      const name = PROVIDERS.find((entry) => entry.value === provider)?.label ?? provider;
      if (live()) this.note(`${cause}。${name} を入れてサインインしてから、「新しいチャット」を押してください。`, true);
    } finally {
      if (this.conversation === id) this.starting = false;
    }
  }
}
