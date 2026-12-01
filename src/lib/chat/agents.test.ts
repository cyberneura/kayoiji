import { describe, expect, it } from 'vitest';
import type { ChatHost, Item, ProtocolOptions } from '$ai-chat/types.ts';
import { createProtocol } from './agents';

function createHost() {
  const items: Item[] = [];
  const written: any[] = [];
  const host: ChatHost = {
    items,
    push: (item) => void items.push(item),
    note: (text, level = 'info') => void items.push({ kind: 'note', text, level }),
    scrollToBottom: () => {},
    write: async (payload) => {
      written.push(payload);
      return true;
    },
    setBusy: () => {},
    setReady: () => {},
    setSession: () => {},
    setUsage: () => {},
    setWorkingDirectory: () => {},
    setCommands: () => {},
    setModels: () => {},
    clear: () => void items.splice(0),
    restart: () => {},
    interruptFailed: () => {}
  };
  return { host, items, written };
}

function options(extra: Partial<ProtocolOptions> = {}): ProtocolOptions {
  return { resume: null, readClaudeSessions: async () => '', ...extra };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('createProtocol (Codex)', () => {
  it('Kayoiji と名乗り、threadParams を thread/start に渡す', async () => {
    // Arrange
    const { host, written } = createHost();
    const protocol = createProtocol('codex', host, options({ threadParams: { sandbox: 'read-only', approvalPolicy: 'never' } }));

    // Act
    protocol.start();
    await settle();
    protocol.handleMessage({ id: written[0].id, result: {} });
    await settle();

    // Assert
    expect(written[0].params.clientInfo).toEqual({ name: 'kayoiji', title: 'Kayoiji', version: '0' });
    const start = written[written.length - 1];
    expect(start.method).toBe('thread/start');
    expect(start.params).toEqual({ sandbox: 'read-only', approvalPolicy: 'never' });
  });

  it('MCP サーバーが残っていれば、Kayoiji の設定の名前を案内して始めない', async () => {
    // Arrange
    const { host, items, written } = createHost();
    const protocol = createProtocol('codex', host, options({ requireNoMcpTools: true }));
    protocol.start();
    await settle();
    protocol.handleMessage({ id: written[0].id, result: {} });
    await settle();
    const list = written[written.length - 1];

    // Act
    protocol.handleMessage({ id: list.id, result: { data: [{ name: 'fs', tools: { read: {} } }] } });
    await settle();

    // Assert
    expect(list.method).toBe('mcpServerStatus/list');
    expect(written.some((payload) => payload.method === 'thread/start')).toBe(false);
    const note = items.find((item) => item.kind === 'note' && item.level === 'error');
    expect(note && note.kind === 'note' ? note.text : '').toContain(
      '止められなかった MCP サーバーがあります (fs)。「ふだんの設定を使う」をオンにすると'
    );
  });
});
