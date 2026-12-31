# Sept × Discord 方式モックアップ — 設計書

> ステータス: **モックアップ（未実装）**。既存コードへの変更なし。動作確認用プロトタイプ: `docs/mockups/sept_discord_mockup.html`（ブラウザで開くだけ、外部依存なし）。

## 1. 対応表: Discord → Sept（既存資産の再利用）

| Discord | Sept 既存資産 | 対応方針 |
|---|---|---|
| Guild（サーバー） | `workspace_id`（`TurnRequest.workspace_id`） | ワークスペース = ギルド。既存の `workspace_id` をそのまま使う |
| Channel（テキスト） | `session_id`（`TurnRequest.session_id`） | セッション = チャンネル。**明示的 `session_id` 伝播の原則を維持**（global active_session_id 禁止） |
| Role / Permission | `ExecutionMode` + 承認ポリシー（`PendingApprovalInfo`） | ロール = 実行モード（ReadOnly / Supervised / Autonomous）。権限ビットではなくモード＋承認で表現 |
| Gateway（WebSocket） | `EventHub`（`seq` + replay ring 2048 + broadcast）+ `/ws`（20s ping） | **ほぼそのまま Gateway 相当**。`events_since(last_seq)` = Discord の Resume 相当 |
| REST API | `/api/sessions/*`, `/api/approvals/*` | チャンネル作成・履歴取得・承認解決は既存 REST を流用 |
| Message | `AgentEvent` / `EventEnvelope` | メッセージ = イベント。`seq` が Discord の `s` シーケンス番号に相当 |
| Bot / Slash Command | `/rag`, `/hive` 等のスラッシュコマンド + `ToolRouter` | `/` コマンドは既存スラッシュ基盤に乗せる |
| Voice Channel | なし（OSC は VRChat 向け） | **モックでは表示のみ**。実音声は SFU/Opus 導入が必要なため Phase 3 以降 |
| Intents | なし | 必要なら `ToolCategory` 単位の購読フィルタとして後付け |

## 2. 画面構成（モックアップ）

```
[ギルド列] [チャンネル列] [メッセージ] [メンバー/詳細]
  ワークスペース    #general        Sept の応答・ツールログ   承認待ち・
  NINE-Agent       #coding         承認モーダル（承認/却下）  コンテキスト使用率
  mesh-qa          #research       /コマンド補完             プロファイル
  (＋)             🔊 voice (表示のみ)
```

- メッセージ送信 → `POST /api/sessions/{id}` 相当（モックでは JS で擬似応答）
- ツール実行 → 承認モーダル（既存 `/api/approvals` の UX を Discord 風に）
- 切断再接続 → `last_seq` から `events_since` で再同期（`ResyncRequired` 相当のバナー）

## 3. 実装フェーズ案（承認制・未着手）

1. **Phase 1（UI のみ）**: `nine-web/assets` に Discord 風レイアウトを追加。既存 `/ws` + `/api/sessions` のみ使用。音声なし。
2. **Phase 2（権限）**: ロール = `ExecutionMode` の切替 UI、承認モーダルの統合。
3. **Phase 3（音声・任意）**: WebRTC SFU は別サービス。ローカルファースト方針と衝突するため **既定では見送り**。

## 4. 非交渉事項との整合

- セッション結合の禁止: チャンネル選択は常に `session_id` を明示伝播。
- 承認: 副作用ツールは承認モーダル必須（自動承認なし）。
- ロック保持禁止: WS ハンドラでセッションロックをネットワーク I/O 中に保持しない（既存設計のまま）。
- 音声 E2EE 等の Discord 固有機能はコピーせず、概念のみ借用。
