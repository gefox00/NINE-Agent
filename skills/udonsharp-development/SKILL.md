# UdonSharp Development

## 適用条件
Write and verify UdonSharp-compatible C# sync/interaction behaviours using conditional compilation for safe testing.

## 必要ツール
- `vrc_world_scaffold`
- `unity_batch_run`
- `edit_file`

## 権限要件
- `workspace_edit`
- `shell_exec`

## 実行手順と検証方法
1. 対象プロジェクト・環境・権限境界を事前確認する（既存 VCC プロジェクト・本番アバターは読み取り専用）。
2. 上記ツールを実行し、終了コード・コンパイルログ・実測メトリクスを取得する。
3. Verify compile errors == [] and sync mode invariants.
4. 失敗時は黙殺せず、原因・エラー分類・復旧手順を記録する。

## 成功条件 / エラー処理
- すべての必須検証チェックが実測で通過すること。
- 未検証または失敗状態のまま `completed` / `active` 扱いしないこと。
- 外部アップロード・有料 API・認証変更・破壊的操作は必ず人間の承認を求めること。
