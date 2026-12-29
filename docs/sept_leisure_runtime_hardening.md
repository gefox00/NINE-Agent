# SEPT LEISURE SYSTEM ／ v0.3.1 からの実行基盤修正

2026-12-29　隔離検証用。本番は無効。

## 検証した範囲

NINE-Agent の HEAD `05e3a5b` に作業ツリーの既存変更を含めて検証した。受領した `SEPT_LEISURE_REVIEW_031.zip` の `leisure.rs` と設計書は修正前の実ファイルと SHA-256 が一致した。指摘の根拠は同梱の `REVIEW_STATUS.md` とコード。旧設計書の「中断フラグと同期」は v0.3.1 では呼び出し前の一回だけだった。また現行ルートの Cargo.toml は正常なワークスペース。マニフェストの復元は行っていない。

隔離した一回の自由活動を次のテストで再現できる。実データや既存の Core サーバーは使わない。

```powershell
cargo test --locked -p nine-agent-core leisure::tests::isolated_activity_interrupt_records_and_explicit_resume -- --exact --nocapture
cargo test --locked -p nine-agent-core leisure
cargo test --locked -p nine-agent-core -p nine-core-client
cargo fmt --all -- --check
cargo clippy --locked -p nine-agent-core -p nine-core-client --all-targets -- -D warnings
cargo check --locked --workspace --all-targets
```

最初の試験は固有の一時ワークスペースで短編の書き出し「窓辺の狐は」を受け取り、次の生成中に割り込む。`LEISURE_EVIDENCE` 行に中断前・中断後の保存内容とスケジューラ状態を出力する。続いて明示的に再開し、`LEISURE_RESUMED` 行に「窓辺の狐は雪を見ていた。」を保存した状態を出力する。本文は MockInferenceBackend の固定データ。実行後に一時領域を除去する。

## 実行の契約

- 呼び出しは `AgentRuntime::run_leisure(LeisureRequest, CancellationToken)` に一本化した。旧同期クロージャ、任意の非同期ステップ、公開 `enable`、自前の Owner / Verifier トークン、ボーナス経路を廃止。旧シグネチャと互換性はない。既存の業務ターン、Jane の提案、mGBA スタブは維持する。
- 通常のコンストラクタでは `leisure_host = None`。テストだけがホストを構築する。`FullAuto`、保存した `enabled: true`、既存ツールの承認では許可しない。権限は HIVE の `root_team_permission_ceiling().derive_child(...)` で空に制限し、ツール一覧が空であることを確認する。ツール要求を受けても実行しない。セッションや長期記憶への書き戻し、プロファイル切替、外部サービスへのフォールバックは行わない。
- 活動 ID を指定し、初回は Queued、再開は同一の目的と `resume = true` を伴う Paused のみ受け付ける。履歴の復旧、対象不明、状態不整合、読み書きの異常はエラー。実行の終了は `RunReport.end_reason`、停止状況は `RunReport.stop` で判定する。呼び出しが Ok でも活動完了とは限らない。

| 終了理由 | 判定 |
|---|---|
| completed | 正しい計測、ツールなし、空白以外の本文、終端の受信、finish_reason が stop。上限を超えない場合のみ。ちょうど最後の許容ステップでの正常終了も含む |
| step_limit | 明示したステップ上限。length の本文は続きとして保存する |
| budget_exhausted | 時間・ステップ・トークンのいずれかが不足、残り実行時間に到達、または計測値が上限超過 |
| timed_out | 要求の期限切れ。スケジューラの待ち時間を含む |
| interrupted | 呼び出し側、通常業務、緊急停止または高優先度の HIVE による中断 |
| incomplete / tool_denied | 推論過程だけの応答、終端欠落、不正な終了、ツール要求など |
| backend_error / unmeasurable | 通信や推論の異常、計測欠落や不正値 |
| recovered | 前回の Active を検出して復旧。自動再開しない |

completed 以外の実行終了は Paused / Idle。目的と可視出力の末尾をそれぞれ最大 8192 バイトで扱う。出力切り詰めは UTF-8 境界を守る。システム指示と reasoning チャンクは保存しない。次のステップには同じ活動の可視出力だけを assistant として引き継ぐ。

## 中断と排他

- ホストの RAII ガード、状態ファイルの OS ロック、既存 HIVE の Background 推論枠を併用する。通常ターン、スラッシュコマンドおよび手動圧縮は余暇を中断して終了処理を待つ。高優先度の HIVE は実行中の余暇専用トークンだけをキャンセルする。待機 Future の破棄でもキューにチケットを残さない。
- 呼び出し Future の破棄でも子トークンをキャンセルする。実行を管理するタスクが同一の推論 Future を最大 2 秒待ち、推論枠を解放してから記録する。要求期限にこの停止待ちと保存時間が加わる。非同期処理が実行スレッドを占有し続ける場合の強制停止機構はない。
- `not_started` は未送信、`returned` は呼び出しの返却、`cancellation_acknowledged` は同じ backend の `BackendError::Cancelled`。中断後の切断エラーや応答待ち超過は `unconfirmed` とし、以降の余暇を永続的に拒否する。業務のスケジューラ全体を停止する処理はない。
- ループバック試験では実際の NineCoreBackend に未完了 SSE を返し、クライアントのキャンセル結果と相手ソケットの EOF / reset を検証する。実機の NINE-Core にはリクエスト単位の GPU 停止確認がない。全体の inflight 件数から特定リクエストの物理停止を推測しない。

## 保存と予算

- `.nine-agent/leisure_state.json.lock` を開いて `File::try_lock` し、読み込みから終了記録まで保持する。ロックファイル自体は削除しない。JSON は同じディレクトリの一意な一時ファイルに書き、sync_all と rename を行う。Unix では親ディレクトリも同期する。8 MiB 超過、未作成、破損、重複 ID、上限引き上げを検出して拒否する。保存失敗は呼び出し元に返し、`leisure_unsaved()` と `PersistenceFailed` にも反映する。
- 上限は 1800 秒、20 ステップ、20000 トークン。既存の低い上限は維持し、旧 bonus 欄は無視する。推論枠の取得前に Active と 1 ステップ分の予約を同時に保存する。通常の待機キャンセルは未送信として戻す。送信前後の判定ができないクラッシュでは予約を残す。
- 予約はプロンプトの UTF-8 バイト数、各メッセージの余裕 32、クライアント設定の最大出力数から算出する。これは隔離試験用の見積もり。計測できた場合は prompt_n + predicted_n で精算する。経過時間は壁時計と計測値の大きい方を秒単位で切り上げ、送信後は最小 1 秒。計測不能ならトークン予約を維持して conservative_charge を立てる。停止未確認なら予約時間も維持する。GPU 時間 0 は未計測を表す。
- length ごとに精算済み出力を保存し、再起動時には開始時との差額を記録する。未精算予約があれば停止未確認として隔離する。子プロセスの推論中終了と Windows のファイル置換拒否を試験した。電源断、ストレージ故障、外部による過去の正常な JSON への差し戻しに対する保証はない。

## 運用上の境界

本番の有効化経路、Web / TUI / CLI の起動指示、Watchdog 連携、独立検証前のボーナスは追加していない。既存の作業領域はツールから書き換えられる。本番を検討する際にはホスト管理の信頼できる保存先と権限判断、モデル固有のトークン上限、Core 側のリクエスト別停止確認が必要になる。
