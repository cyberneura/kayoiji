import { describe, expect, it } from 'vitest';
import type { ChatHost, Item } from './beckwell/types';
import { createFmProtocol } from './fm';

function setup(start: () => Promise<boolean> = async () => true) {
  const state = { busy: true, ready: false, started: 0, stopped: 0, prompts: [] as string[] };
  const items: Item[] = [];
  const host: ChatHost = {
    items,
    push: (item) => void items.push(item),
    note: (text, level = 'info') => void items.push({ kind: 'note', text, level }),
    scrollToBottom: () => {},
    write: async () => true,
    setBusy: (busy) => void (state.busy = busy),
    turnStarted: () => void state.started++,
    setReady: (ready) => void (state.ready = ready),
    setSession: () => {},
    setUsage: () => {},
    setWorkingDirectory: () => {},
    setCommands: () => {},
    setModels: () => {},
    clear: () => {},
    restart: () => {},
    interruptFailed: () => {}
  };
  const protocol = createFmProtocol(host, {
    respond: async (prompt) => {
      state.prompts.push(prompt);
      return start();
    },
    stop: async () => void state.stopped++
  });
  return { protocol, items, state };
}

describe('fm protocol', () => {
  it('is ready without starting a process', () => {
    const { protocol, state } = setup();

    protocol.start();

    expect(state.ready).toBe(true);
    expect(state.prompts).toEqual([]);
  });

  it('joins the streamed output into one answer and ends the turn', async () => {
    // Arrange
    const { protocol, items, state } = setup();
    await protocol.send('prompt');

    // Act
    protocol.handleChunk('猫は');
    protocol.handleChunk('静かです。\n');
    protocol.handleExit(0);

    // Assert
    expect(state.prompts).toEqual(['prompt']);
    expect(state.started).toBe(1);
    expect(state.busy).toBe(false);
    expect(items[0]).toEqual({ kind: 'text', text: '猫は静かです。', streaming: false });
    expect(items[1]).toMatchObject({ kind: 'result', finalText: '猫は静かです。' });
    expect(items).toHaveLength(2);
  });

  it('ends the turn when the process could not be started', async () => {
    const { protocol, items, state } = setup(async () => false);

    await protocol.send('prompt');
    protocol.handleChunk('遅れて届いた出力');

    expect(state.busy).toBe(false);
    expect(state.started).toBe(0);
    expect(items).toEqual([]);
  });

  it('reports a failed run and does not offer its partial text as the answer', async () => {
    const { protocol, items, state } = setup();
    await protocol.send('prompt');

    protocol.handleChunk('途中まで');
    protocol.handleExit(1);

    expect(state.busy).toBe(false);
    expect(state.started).toBe(0);
    expect(items[1]).toMatchObject({ kind: 'result', finalText: undefined });
    expect(items[2]).toMatchObject({ kind: 'note', level: 'error' });
  });

  it('closes a partial answer when the error text arrived after it', async () => {
    // Arrange: 途中まで答えた後に、fm のエラーの注記が並ぶ (終了の知らせより先に届く)。
    const { protocol, items } = setup();
    await protocol.send('prompt');
    protocol.handleChunk('途中まで');
    items.push({ kind: 'note', text: 'guardrails were triggered', level: 'error' });

    // Act
    protocol.handleExit(1);

    // Assert
    expect(items[0]).toEqual({ kind: 'text', text: '途中まで', streaming: false });
  });

  it('counts the message as received only once the answer has finished', async () => {
    const { protocol, state } = setup();

    await protocol.send('prompt');
    const whileAnswering = state.started;
    protocol.handleExit(0);

    expect(whileAnswering).toBe(0);
    expect(state.started).toBe(1);
  });

  it('stops the process on interrupt and ignores what arrives afterwards', async () => {
    // Arrange
    const { protocol, items, state } = setup();
    await protocol.send('prompt');
    protocol.handleChunk('途中');

    // Act
    const interrupted = await protocol.interrupt();
    protocol.handleChunk('止めた後');
    protocol.handleExit(null);

    // Assert
    expect(interrupted).toBe(true);
    expect(state.stopped).toBe(1);
    expect(state.started).toBe(0);
    expect(state.busy).toBe(false);
    expect(items[0]).toEqual({ kind: 'text', text: '途中', streaming: false });
    expect(items.filter((item) => item.kind === 'result')).toHaveLength(1);
  });

  it('has nothing to interrupt between turns', async () => {
    const { protocol, state } = setup();

    expect(await protocol.interrupt()).toBe(false);
    expect(state.stopped).toBe(0);
  });
});
