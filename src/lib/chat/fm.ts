// fm (Apple の Foundation Models の CLI) とのやり取り。1 通ごとに `fm respond` を起動し、標準出力に流れてくる
// 答えの文章をそのまま並べる。会話の続きは、fm が書く記録のファイルで引き継ぐ (Rust の `agent_respond`)。
// ツールも許可の確認も無い。
import { finishInterruptedTurn, type ChatHost, type ChatProtocol } from './beckwell/types';

/** fm のプロセスへの口。 */
export interface FmIo {
  /** 1 通を送る。起動できなければ false (理由は画面に出し済み)。 */
  respond(prompt: string): Promise<boolean>;
  /** 答えている途中のプロセスを止める。 */
  stop(): Promise<void>;
}

export type FmProtocol = ChatProtocol & {
  /** 標準出力に届いた、答えの文章の続き。 */
  handleChunk(text: string): void;
  /** プロセスが終わった。 */
  handleExit(code: number | null): void;
};

export function createFmProtocol(host: ChatHost, io: FmIo): FmProtocol {
  // 答えを待っているターンがあるか。止めた後に届いた出力を、次のターンに混ぜない。
  let running = false;
  let startedAt = 0;
  // 送った回数。前のターンの起動の結果が遅れて戻った時に、今のターンを終わらせない。
  let turns = 0;

  /** 今のターンの、流れている途中の答え。答えの後ろに、fm のエラーの注記が並んでいることがある。 */
  function streamingText() {
    for (let index = host.items.length - 1; index >= 0; index--) {
      const item = host.items[index];
      if (item.kind === 'user') break;
      if (item.kind === 'text' && item.streaming) return item;
    }
    return null;
  }

  function seconds(): string {
    return ((Date.now() - startedAt) / 1000).toFixed(1);
  }

  return {
    start() {
      host.setSession({ sessionId: '', model: 'Apple Foundation Models', detail: 'この Mac の中で動く' });
      host.setReady(true);
    },

    async listSessions() {
      return [];
    },

    handleMessage() {},

    async send(text: string) {
      const turn = ++turns;
      startedAt = Date.now();
      running = true;
      if (!(await io.respond(text)) && turn === turns) {
        running = false;
        host.setBusy(false);
      }
    },

    handleChunk(text: string) {
      if (!running) return;
      const target = streamingText();
      if (target) target.text += text;
      else host.push({ kind: 'text', text, streaming: true });
      host.scrollToBottom();
    },

    handleExit(code: number | null) {
      if (!running) return;
      running = false;
      const target = streamingText();
      let finalText: string | undefined;
      if (target) {
        // fm は答えの終わりに改行を 1 つ足す。
        target.text = target.text.replace(/\n$/, '');
        target.streaming = false;
        finalText = target.text;
      }
      const succeeded = code === 0;
      // fm が会話を覚えるのは、正常に終わった時に書く記録だけ。失敗や停止のターンは、fm に残らない。
      // 受け取ったことにすると、次の 1 通がコンテクストを「前と同じ」として省いてしまう。
      if (succeeded) host.turnStarted?.();
      host.setBusy(false);
      host.push({
        kind: 'result',
        summary: `${succeeded ? 'success' : 'error'} · ${seconds()}s`,
        at: Date.now(),
        finalText: succeeded ? finalText : undefined
      });
      // 失敗の理由は、fm が標準エラーに書いたものが先に画面に出ている。
      if (!succeeded) host.note(`fm が失敗しました (終了コード ${code ?? '不明'})`, 'error');
    },

    async interrupt() {
      if (!running) return false;
      running = false;
      await io.stop();
      finishInterruptedTurn(host);
      host.setBusy(false);
      host.push({ kind: 'result', summary: `interrupted · ${seconds()}s`, at: Date.now() });
      host.note('(interrupted)');
      return true;
    },

    async respondPermission() {}
  };
}
