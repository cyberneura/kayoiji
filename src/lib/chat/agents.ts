// 共有のチャットのエンジン (vendor/beckwell-ai-chat) から、AI ごとのプロトコルを選ぶ。
import { createClaudeProtocol } from '$ai-chat/claude.ts';
import { createCodexProtocol } from '$ai-chat/codex.ts';
import type { ChatHost, ChatProtocol, ProtocolOptions } from '$ai-chat/types.ts';

export type ChatAgent = 'claude' | 'codex';

const CLIENT_INFO = { name: 'kayoiji', title: 'Kayoiji', version: '0' };

export function mcpToolsRemainMessage(servers: string[]): string {
  return `止められなかった MCP サーバーがあります (${servers.join(', ')})。「ふだんの設定を使う」をオンにすると、MCP サーバーを使う設定で起動します`;
}

export function createProtocol(agent: ChatAgent, host: ChatHost, options: ProtocolOptions): ChatProtocol {
  return agent === 'codex'
    ? createCodexProtocol(host, { clientInfo: CLIENT_INFO, mcpToolsRemainMessage, ...options })
    : createClaudeProtocol(host, options);
}
