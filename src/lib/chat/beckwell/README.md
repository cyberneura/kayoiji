# Beckwell のチャットのエンジン

Cyberneura の Beckwell (revision `d9c5c3456cd1bf3fdedb7f050a28e6cc33560983`、MIT) のチャットの通信の解釈を、
Astragal (`src/chat/beckwell`) に写されたものから写した。ライセンスの表記は `THIRD-PARTY-NOTICES.md` にある。

- `claude.ts`: Claude Code の stream-json
- `codex.ts`: Codex の app-server の JSON-RPC
- `types.ts`: 画面に並べる項目 (`Item`) と、画面への口 (`ChatHost`)
- `questions.ts`: Claude Code の AskUserQuestion
- `markdown.ts`、`copy.ts`: 答えの Markdown の表示 (marked と DOMPurify) と、コードのコピー
- `scroll.ts`: 会話の末尾への自動スクロールを続けるかどうか
- `claude-sessions.ts`、`index.ts` の一部: 過去のセッションの続き。Kayoiji の画面からは使っていない

## Kayoiji で変えた点

- `codex.ts`: クライアントの名前を Kayoiji にした。`thread/start` と `thread/resume` に `ProtocolOptions.threadParams`
  (サンドボックス、承認の方針、指示、モデル) を渡す。ネットワークへの接続の承認に、接続先を足した。
  相手の側で片付いた承認 (`serverRequest/resolved`) のカードを、押せないようにした
- `types.ts`: `ProtocolOptions.threadParams` と `requireNoMcpTools` を足した
- `codex.ts`: `requireNoMcpTools` の時は、スレッドを始める前に `mcpServerStatus/list` で、ツールを持つ MCP サーバーが
  残っていないことを確かめる。残っていれば始めない
- `markdown.ts`: コードブロックに、エディターに入れるボタン (`../insert.ts`) を足した

Astragal の側で変えてある点 (`ChatHost.turnStarted`、`finalText`、`replayHistory`、Codex の作業ディレクトリの切り替え) は、
そのまま入っている。写し直す時は、上の変えた点を残し、`pnpm test` と `pnpm check` を通してから、実際の CLI で確かめる。
