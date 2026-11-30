import { describe, expect, it } from 'vitest';
import { Chat, type AgentIo, type Provider } from './chat.svelte';
import { INSTRUCTIONS, type ChatContext } from './context';

type Call =
  | { command: 'start'; id: number; agent: string; instructions: string; model: string; inherit: boolean }
  | { command: 'respond'; id: number; conversation: number; prompt: string }
  | { command: 'write'; id: number; payload: any }
  | { command: 'stop'; id: number; generation: number };

type Command = Call['command'] | 'reset';

/** 呼び出しを、外から進めるまで待たせる。`fail` で進めると、その呼び出しは失敗する。 */
function gate() {
  let open!: () => void;
  let fail!: (reason: string) => void;
  const opened = new Promise<void>((resolve, reject) => {
    open = resolve;
    fail = (reason) => reject(new Error(reason));
  });
  return { opened, open, fail };
}

/**
 * Rust の側の代わり。呼ばれた内容を覚える。`holds` にコマンドを入れると、その次の 1 回の呼び出しを、
 * 入れた門が開くまで待たせる。
 */
function setup(provider: Provider, failing: Partial<Record<Call['command'], string>> = {}) {
  const calls: Call[] = [];
  const holds: Partial<Record<Command, Promise<void>>> = {};
  const generations: number[] = [];
  const pass = async (command: Command) => {
    const hold = holds[command];
    delete holds[command];
    await hold;
    if (command !== 'reset' && failing[command]) throw new Error(failing[command]);
  };
  const io: AgentIo = {
    reset: async () => {
      await pass('reset');
      return { highestId: 10, generation: 3, cwd: '/data/textpad' };
    },
    start: async (id, generation, agent, instructions, model, inherit) => {
      calls.push({ command: 'start', id, agent, instructions, model, inherit });
      generations.push(generation);
      await pass('start');
    },
    respond: async (id, _generation, conversation, prompt) => {
      calls.push({ command: 'respond', id, conversation, prompt });
      await pass('respond');
    },
    write: async (id, line) => {
      calls.push({ command: 'write', id, payload: JSON.parse(line) });
      await pass('write');
    },
    stop: async (id, generation) => {
      calls.push({ command: 'stop', id, generation });
      await pass('stop');
    }
  };
  const chat = new Chat(io);
  chat.provider = provider;
  const of = <C extends Call['command']>(command: C) =>
    calls.filter((call): call is Extract<Call, { command: C }> => call.command === command);
  return { chat, calls, of, holds, generations };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

function context(text: string): ChatContext {
  return { editor: { text, selection: '' }, text: '', files: [] };
}

describe('Chat with fm', () => {
  it('sends the editor content once and marks it unchanged afterwards', async () => {
    // Arrange
    const { chat, of } = setup('fm');
    await chat.init();
    await chat.open();

    // Act: 1 通目に答えが返ってから、同じ内容のまま 2 通目を送る。
    expect(chat.send('直して', context('下書き'))).toBe(true);
    await settle();
    const first = of('respond')[0];
    chat.chunk(first.id, '直しました\n');
    chat.exit(first.id, 0);
    expect(chat.send('もう一度', context('下書き'))).toBe(true);
    await settle();

    // Assert
    const [, second] = of('respond');
    expect(JSON.parse(first.prompt)).toEqual({ request: '直して', editor: { text: '下書き', selection: '' } });
    expect(JSON.parse(second.prompt)).toEqual({ request: 'もう一度', editor: 'unchanged' });
    // 2 通とも同じ会話の記録を使い、プロセスの ID は 1 通ごとに変わる。
    expect(second.conversation).toBe(first.conversation);
    expect(second.id).not.toBe(first.id);
    expect(first.id).toBeGreaterThan(10);
    expect(chat.items.map((item) => item.kind)).toEqual(['note', 'user', 'note', 'text', 'result', 'user', 'note']);
    expect(chat.items[3]).toMatchObject({ text: '直しました', streaming: false });
  });

  it('sends the context again when the previous message never reached the AI', async () => {
    // Arrange
    const { chat, of } = setup('fm', { respond: 'fm が無い' });
    await chat.init();
    await chat.open();

    // Act
    chat.send('直して', context('下書き'));
    await settle();
    chat.send('直して', context('下書き'));
    await settle();

    // Assert
    expect(chat.busy).toBe(false);
    expect(JSON.parse(of('respond')[1].prompt).editor).toEqual({ text: '下書き', selection: '' });
    expect(chat.items.some((item) => item.kind === 'note' && item.level === 'error')).toBe(true);
  });

  it('sends the context again after fm failed, because fm keeps no record of a failed turn', async () => {
    // Arrange
    const { chat, of } = setup('fm');
    await chat.init();
    await chat.open();
    chat.send('直して', context('下書き'));
    await settle();

    // Act: fm が失敗で終わる (ガードレールなど)。エディターを変えずに送り直す。
    chat.exit(of('respond')[0].id, 1);
    chat.send('直して', context('下書き'));
    await settle();

    // Assert
    expect(JSON.parse(of('respond')[1].prompt).editor).toEqual({ text: '下書き', selection: '' });
  });

  it('sends the context again after the answer was stopped', async () => {
    const { chat, of } = setup('fm');
    await chat.init();
    await chat.open();
    chat.send('直して', context('下書き'));
    await settle();

    await chat.interrupt();
    chat.send('直して', context('下書き'));
    await settle();

    expect(of('stop').map((call) => call.id)).toEqual([of('respond')[0].id]);
    expect(JSON.parse(of('respond')[1].prompt).editor).toEqual({ text: '下書き', selection: '' });
  });

  it('keeps a stop that finishes late from touching the next conversation', async () => {
    // Arrange: 答えの途中で「止める」。止める処理が Rust から戻る前に…
    const { chat, of, holds } = setup('fm');
    await chat.init();
    await chat.open();
    chat.send('一通目', context(''));
    await settle();
    chat.chunk(of('respond')[0].id, '前の答え');
    const stop = gate();
    holds.stop = stop.opened;
    const stopping = chat.interrupt();

    // Act: …「新しいチャット」で始め直して、次の答えが流れ始める。そこで前の止める処理が戻る。
    await chat.restart();
    chat.send('二通目', context(''));
    await settle();
    chat.chunk(of('respond')[1].id, '新しい答え');
    stop.open();
    await stopping;

    // Assert: 新しい答えは流れている途中のままで、中止の印も付かない。
    expect(chat.items.find((item) => item.kind === 'text')).toEqual({ kind: 'text', text: '新しい答え', streaming: true });
    expect(chat.items.some((item) => item.kind === 'result')).toBe(false);
    expect(chat.busy).toBe(true);
  });

  it('does not end the next answer when the start of a stopped one fails late', async () => {
    // Arrange: 起動の返事を待っている間に「止める」。Rust は、止めた番号の起動を後から断る。
    const { chat, of, holds } = setup('fm');
    await chat.init();
    await chat.open();
    const start = gate();
    holds.respond = start.opened;
    chat.send('一通目', context(''));
    await settle();
    await chat.interrupt();

    // Act: 次の 1 通の答えが流れ始めてから、前の起動が断られて戻る。
    chat.send('二通目', context(''));
    await settle();
    const second = of('respond')[1];
    chat.chunk(second.id, '答えの');
    start.fail('起動する前に止められました');
    await settle();
    chat.chunk(second.id, '続き');

    // Assert
    expect(chat.busy).toBe(true);
    expect(chat.items.find((item) => item.kind === 'text')).toMatchObject({ text: '答えの続き', streaming: true });
    expect(chat.items.some((item) => item.kind === 'note' && item.level === 'error')).toBe(false);
  });

  it('does not accept a message while an answer is being written', async () => {
    const { chat, of } = setup('fm');
    await chat.init();
    await chat.open();
    chat.send('一通目', context(''));
    await settle();

    const accepted = chat.send('二通目', context(''));

    expect(accepted).toBe(false);
    expect(of('respond')).toHaveLength(1);
  });

  it('stops the running answer and forgets the conversation on a new chat', async () => {
    // Arrange
    const { chat, of } = setup('fm');
    await chat.init();
    await chat.open();
    chat.send('直して', context('下書き'));
    await settle();
    const first = of('respond')[0];

    // Act
    await chat.restart();
    chat.chunk(first.id, '前の会話の答え');
    chat.exit(first.id, 0);
    chat.send('直して', context('下書き'));
    await settle();

    // Assert: 前の答えは混ざらず、新しい会話にはコンテクストを送り直す。
    const second = of('respond')[1];
    expect(of('stop').map((call) => call.id)).toContain(first.id);
    expect(second.conversation).not.toBe(first.conversation);
    expect(JSON.parse(second.prompt).editor).toEqual({ text: '下書き', selection: '' });
    expect(chat.items.some((item) => item.kind === 'text')).toBe(false);
  });
});

describe('Chat with Claude Code', () => {
  it('starts the process with the instructions when the chat is first opened', async () => {
    const { chat, of } = setup('claude');
    await chat.init();

    await chat.open();
    await chat.open();
    await settle();

    expect(of('start')).toEqual([
      { command: 'start', id: 11, agent: 'claude', instructions: INSTRUCTIONS, model: 'claude-sonnet-5-5', inherit: false }
    ]);
    expect(of('write')[0].payload).toMatchObject({ type: 'control_request', request: { subtype: 'initialize' } });
    expect(chat.ready).toBe(true);
    expect(chat.cwd).toBe('/data/textpad');
  });

  it('writes the message as a user turn and shows the streamed answer', async () => {
    // Arrange
    const { chat, of } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();

    // Act
    chat.send('直して', context('下書き'));
    await settle();
    const event = (payload: unknown) => chat.line(11, JSON.stringify(payload));
    event({ type: 'stream_event', event: { type: 'content_block_start', content_block: { type: 'text' } } });
    event({ type: 'stream_event', event: { type: 'content_block_delta', delta: { type: 'text_delta', text: '直し' } } });
    event({ type: 'assistant', message: { content: [{ type: 'text', text: '直しました' }] } });
    event({ type: 'result', subtype: 'success', result: '直しました', num_turns: 1, duration_ms: 1200 });

    // Assert
    const sent = of('write').at(-1)!.payload;
    expect(sent.type).toBe('user');
    expect(JSON.parse(sent.message.content).request).toBe('直して');
    expect(chat.busy).toBe(false);
    expect(chat.items.find((item) => item.kind === 'text')).toMatchObject({ text: '直しました', streaming: false });
  });

  it('answers a permission request once, even when the button is pressed twice', async () => {
    // Arrange
    const { chat, of } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();
    chat.line(
      11,
      JSON.stringify({
        type: 'control_request',
        request_id: 'r1',
        request: { subtype: 'can_use_tool', tool_name: 'Bash', input: { command: 'touch a' } }
      })
    );
    const item = chat.items.find((entry) => entry.kind === 'permission')!;

    // Act
    await Promise.all([chat.respondPermission(item, 'deny'), chat.respondPermission(item, 'allow')]);

    // Assert
    const responses = of('write').filter((call) => call.payload.type === 'control_response');
    expect(responses).toHaveLength(1);
    expect(responses[0].payload.response.response.behavior).toBe('deny');
  });

  it('waits for the numbers from the Rust side before starting the process', async () => {
    // Arrange: 初期化の返事が届く前に、チャットを開く。
    const { chat, of, holds, generations } = setup('claude');
    const reset = gate();
    holds.reset = reset.opened;
    const initializing = chat.init();

    // Act
    const opening = chat.open();
    await settle();
    const startedEarly = of('start').length;
    reset.open();
    await initializing;
    await opening;

    // Assert: 返事で受け取った世代と、その次の番号で起動する。
    expect(startedEarly).toBe(0);
    expect(of('start').map((call) => call.id)).toEqual([11]);
    expect(generations).toEqual([3]);
  });

  it('does not stop the next turn with a stop pressed during the previous one', async () => {
    // Arrange: 許可を待っているターンで「止める」。許可を断る書き込みが戻る前に…
    const { chat, of, holds } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();
    chat.send('一通目', context(''));
    await settle();
    const event = (payload: unknown) => chat.line(11, JSON.stringify(payload));
    event({ type: 'control_request', request_id: 'r1', request: { subtype: 'can_use_tool', tool_name: 'Bash', input: {} } });
    const write = gate();
    holds.write = write.opened;
    const stopping = chat.interrupt();

    // Act: …そのターンが終わり、次の 1 通を送る。そこで書き込みが戻る。
    event({ type: 'result', subtype: 'success', result: '', num_turns: 1 });
    chat.send('二通目', context(''));
    await settle();
    write.open();
    await stopping;

    // Assert
    const interrupts = of('write').filter((call) => call.payload.request?.subtype === 'interrupt');
    expect(interrupts).toEqual([]);
    expect(chat.busy).toBe(true);
  });

  it('starts a new chat with the model that was chosen', async () => {
    const { chat, of } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();

    await chat.setModel(' claude-haiku-5-5 ');
    await chat.setModel('claude-haiku-5-5');

    expect(of('stop').map((call) => call.id)).toEqual([11]);
    expect(of('start').map((call) => call.model)).toEqual(['claude-sonnet-5-5', 'claude-haiku-5-5']);
    expect(chat.models).toEqual({ claude: 'claude-haiku-5-5', codex: 'gpt-6.2-sol' });
  });

  it('starts without the settings of the CLI unless they are asked for, and restarts when that changes', async () => {
    const { chat, of } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();

    await chat.setInherit(true);
    await chat.setInherit(true);

    expect(of('start').map((call) => call.inherit)).toEqual([false, true]);
    expect(of('stop').map((call) => call.id)).toEqual([11]);
  });

  it('does not start a second process when a new chat is requested while the first start is waiting', async () => {
    // Arrange: 初期化の返事を待っている間に「新しいチャット」。
    const { chat, of, holds } = setup('claude');
    const reset = gate();
    holds.reset = reset.opened;
    const opening = chat.open();
    await settle();

    // Act
    await chat.restart();
    await chat.setProvider('codex');
    reset.open();
    await opening;

    // Assert
    expect(of('start').map((call) => [call.id, call.agent])).toEqual([[11, 'claude']]);
  });

  it('hands writes to the process in the order they were made', async () => {
    // Arrange: 「止める」の書き込みが Rust に渡っている途中で、ターンが終わる。
    const { chat, of, holds } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();
    chat.send('一通目', context(''));
    await settle();
    const write = gate();
    holds.write = write.opened;
    const stopping = chat.interrupt();
    await settle();
    chat.line(11, JSON.stringify({ type: 'result', subtype: 'success', result: '', num_turns: 1 }));

    // Act: 次の 1 通を送る。止める指示がまだ渡り切っていない。
    chat.send('二通目', context(''));
    await settle();
    const whileStopping = of('write').at(-1)!.payload;
    write.open();
    await stopping;
    await settle();

    // Assert: 次の 1 通は、止める指示の後に渡す (先に渡ると、次の答えが止まる)。
    expect(whileStopping.request?.subtype).toBe('interrupt');
    expect(JSON.parse(of('write').at(-1)!.payload.message.content).request).toBe('二通目');
  });

  it('does not switch the AI while a process is starting', async () => {
    const { chat, of, holds } = setup('claude');
    await chat.init();
    const start = gate();
    holds.start = start.opened;
    const opening = chat.open();
    await settle();

    await chat.setProvider('codex');
    start.open();
    await opening;

    expect(chat.provider).toBe('claude');
    expect(of('start').map((call) => call.agent)).toEqual(['claude']);
  });

  it('does not start a process on a new chat when the first setup failed', async () => {
    // Arrange: 初期化 (AI の出力の購読を含む) が失敗する。
    const { chat, of, holds } = setup('claude');
    const reset = gate();
    holds.reset = reset.opened;
    const opening = chat.open();
    reset.fail('購読できませんでした');
    await opening;
    const reset2 = gate();
    holds.reset = reset2.opened;

    // Act: 「新しいチャット」。初期化は、もう一度失敗する。
    const restarting = chat.restart();
    reset2.fail('購読できませんでした');
    await restarting;

    // Assert
    expect(of('start')).toEqual([]);
    expect(chat.starting).toBe(false);
    expect(chat.items.filter((item) => item.kind === 'note' && item.level === 'error')).toHaveLength(2);
  });

  it('reports the exit of the process and stops accepting messages', async () => {
    const { chat } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();

    chat.exit(11, 1);

    expect(chat.ready).toBe(false);
    expect(chat.send('直して', context(''))).toBe(false);
    expect(chat.items.at(-1)).toMatchObject({ kind: 'note', level: 'error' });
  });

  it('ignores output from the process of the previous conversation', async () => {
    // Arrange
    const { chat, of } = setup('claude');
    await chat.init();
    await chat.open();
    await settle();

    // Act
    await chat.restart();
    await settle();
    chat.line(11, JSON.stringify({ type: 'assistant', message: { content: [{ type: 'text', text: '前の会話' }] } }));
    chat.exit(11, 0);

    // Assert
    // 止める指示にも、初期化で受け取った世代を添える。
    expect(of('stop')).toEqual([{ command: 'stop', id: 11, generation: 3 }]);
    expect(of('start').map((call) => call.id)).toEqual([11, 12]);
    expect(chat.items.some((item) => item.kind === 'text')).toBe(false);
    expect(chat.ready).toBe(true);
  });

  it('explains what to do when the process cannot be started', async () => {
    const { chat } = setup('claude', { start: 'No such file or directory' });
    await chat.init();

    await chat.open();

    expect(chat.ready).toBe(false);
    expect(chat.starting).toBe(false);
    expect(chat.items.at(-1)).toMatchObject({ kind: 'note', level: 'error' });
  });
});

describe('Chat with Codex', () => {
  it('starts the thread in a read-only sandbox that it cannot ask to leave', async () => {
    // Arrange
    const { chat, of } = setup('codex');
    await chat.init();
    await chat.open();
    await settle();
    const initialize = of('write')[0].payload;

    // Act: initialize に返事が届くと、MCP サーバーの一覧を確かめてから、thread/start を送る。
    chat.line(11, JSON.stringify({ id: initialize.id, result: {} }));
    await settle();
    const list = of('write').find((call) => call.payload.method === 'mcpServerStatus/list')!.payload;
    chat.line(11, JSON.stringify({ id: list.id, result: { data: [{ name: 'stopped', tools: {} }] } }));
    await settle();

    // Assert
    const start = of('write').find((call) => call.payload.method === 'thread/start')!.payload;
    expect(initialize.method).toBe('initialize');
    expect(start.params).toEqual({
      sandbox: 'read-only',
      approvalPolicy: 'never',
      developerInstructions: INSTRUCTIONS,
      model: 'gpt-6.2-sol'
    });
  });

  it('does not start the thread while an MCP server that should have been stopped still offers tools', async () => {
    // Arrange: 起動の引数で止めたつもりの MCP サーバーが、ツールを持ったまま残っている。
    const { chat, of } = setup('codex');
    await chat.init();
    await chat.open();
    await settle();
    chat.line(11, JSON.stringify({ id: of('write')[0].payload.id, result: {} }));
    await settle();
    const list = of('write').find((call) => call.payload.method === 'mcpServerStatus/list')!.payload;

    // Act
    chat.line(
      11,
      JSON.stringify({ id: list.id, result: { data: [{ name: 'stopped', tools: {} }, { name: 'node_repl', tools: { js: {} } }] } })
    );
    await settle();

    // Assert
    expect(of('write').some((call) => call.payload.method === 'thread/start')).toBe(false);
    expect(chat.ready).toBe(false);
    expect(chat.items.at(-1)).toMatchObject({ kind: 'note', level: 'error' });
    expect(chat.items.at(-1)).toHaveProperty('text', expect.stringContaining('node_repl'));
  });

  it('starts the thread without that check when the usual settings were asked for', async () => {
    const { chat, of } = setup('codex');
    chat.inherit = true;
    await chat.init();
    await chat.open();
    await settle();

    chat.line(11, JSON.stringify({ id: of('write')[0].payload.id, result: {} }));
    await settle();

    expect(of('write').some((call) => call.payload.method === 'mcpServerStatus/list')).toBe(false);
    expect(of('write').some((call) => call.payload.method === 'thread/start')).toBe(true);
    expect(of('start')[0].inherit).toBe(true);
  });

  it('leaves the model to the CLI when the model field is empty', async () => {
    const { chat, of } = setup('codex');
    chat.models.codex = '';
    await chat.init();
    await chat.open();
    await settle();

    chat.line(11, JSON.stringify({ id: of('write')[0].payload.id, result: {} }));
    await settle();
    const list = of('write').find((call) => call.payload.method === 'mcpServerStatus/list')!.payload;
    chat.line(11, JSON.stringify({ id: list.id, result: { data: [] } }));
    await settle();

    const start = of('write').find((call) => call.payload.method === 'thread/start')!.payload;
    expect('model' in start.params).toBe(false);
    expect(of('start')[0].model).toBe('');
  });

  it('keeps a card retired when its answer was still being written during the restart', async () => {
    // Arrange: 承認の返事を書いている途中で、Codex を起動し直す。
    const { chat, of, holds } = setup('codex');
    await chat.init();
    await chat.open();
    await settle();
    const event = (id: number, payload: unknown) => chat.line(id, JSON.stringify(payload));
    const answer = (id: number, method: string, result: unknown) =>
      event(id, { id: of('write').findLast((call) => call.id === id && call.payload.method === method)!.payload.id, result });
    answer(11, 'initialize', {});
    await settle();
    answer(11, 'mcpServerStatus/list', { data: [] });
    await settle();
    answer(11, 'thread/start', { thread: { id: 'thread-1' } });
    chat.send('実行して', context(''));
    await settle();
    answer(11, 'turn/start', { turn: { id: 'turn-1' } });
    event(11, { method: 'item/started', params: { item: { type: 'commandExecution', id: 'c1', command: 'sleep 60' } } });
    event(11, { id: 0, method: 'item/commandExecution/requestApproval', params: { itemId: 'c1', command: 'rm a' } });
    const card = chat.items.find((item) => item.kind === 'permission')!;
    const write = gate();
    holds.write = write.opened;
    const answering = chat.respondPermission(card, 'allow');

    // Act: 起動し直した後で、前のプロセスへの書き込みが戻る。エンジンは「送れなかった」として未決に戻す。
    event(11, { method: 'turn/completed', params: { turn: { status: 'interrupted' } } });
    await settle();
    write.open();
    await answering;
    await chat.respondPermission(card, 'allow');

    // Assert: カードは押せないままで、新しいプロセス (12) には承認の返事を書かない。
    expect(of('start').map((call) => call.id)).toEqual([11, 12]);
    expect(card).toMatchObject({ decision: 'deny' });
    expect(of('write').filter((call) => call.id === 12 && 'result' in call.payload)).toEqual([]);
  });

  it('retires an unanswered approval when the process is restarted, so it cannot answer a reused request id', async () => {
    // Arrange: コマンドの承認を待っているターンが中止で終わり、Codex を起動し直す。
    const { chat, of } = setup('codex');
    await chat.init();
    await chat.open();
    await settle();
    const event = (id: number, payload: unknown) => chat.line(id, JSON.stringify(payload));
    const answer = (id: number, method: string, result: unknown) =>
      event(id, { id: of('write').findLast((call) => call.id === id && call.payload.method === method)!.payload.id, result });
    answer(11, 'initialize', {});
    await settle();
    answer(11, 'mcpServerStatus/list', { data: [] });
    await settle();
    answer(11, 'thread/start', { thread: { id: 'thread-1' } });
    chat.send('実行して', context(''));
    await settle();
    answer(11, 'turn/start', { turn: { id: 'turn-1' } });
    event(11, { method: 'item/started', params: { item: { type: 'commandExecution', id: 'c1', command: 'sleep 60' } } });
    event(11, { id: 0, method: 'item/commandExecution/requestApproval', params: { itemId: 'c1', command: 'rm a' } });
    const card = chat.items.find((item) => item.kind === 'permission')!;

    // Act: 中止されたターンにコマンドが残っていると、エンジンがプロセスを起動し直す。その後で古いカードを押す。
    event(11, { method: 'turn/completed', params: { turn: { status: 'interrupted' } } });
    await settle();
    await chat.respondPermission(card, 'allow');

    // Assert: 新しいプロセス (12) には、承認の返事を書かない。
    expect(of('start').map((call) => call.id)).toEqual([11, 12]);
    expect(card).toMatchObject({ decision: 'deny' });
    expect(of('write').filter((call) => call.id === 12 && 'result' in call.payload)).toEqual([]);
    expect(of('write').find((call) => call.id === 12 && call.payload.method === 'initialize')).toBeDefined();
  });

  it('shows the host of a network approval', async () => {
    const { chat, of } = setup('codex');
    await chat.init();
    await chat.open();
    await settle();

    chat.line(
      11,
      JSON.stringify({
        id: 0,
        method: 'item/commandExecution/requestApproval',
        params: { itemId: 'c1', command: 'curl', networkApprovalContext: { host: 'example.com', protocol: 'https' } }
      })
    );

    expect(of('write')[0].payload.method).toBe('initialize');
    expect(chat.items.find((item) => item.kind === 'permission')).toMatchObject({
      input: { command: 'curl', network: { host: 'example.com', protocol: 'https' } }
    });
  });
});
