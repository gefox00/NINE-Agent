# Hugging Face Space Evaluation

## 適用条件
Audit Space SDK, runtime state, hardware, license, auth, Gradio/MCP API exposure, and local RAM/VRAM feasibility.

## 必要ツール
- `hf_space_inspect`
- `hf_local_feasibility`

## 権限要件
- `read_only`

## 実行手順と検証方法
1. 対象プロジェクト・環境・権限境界を事前確認する（既存 VCC プロジェクト・本番アバターは読み取り専用）。
2. 上記ツールを実行し、終了コード・コンパイルログ・実測メトリクスを取得する。
3. Never register API-less Spaces as tools; warn about external data egress.
4. 失敗時は黙殺せず、原因・エラー分類・復旧手順を記録する。

## 成功条件 / エラー処理
- すべての必須検証チェックが実測で通過すること。
- 未検証または失敗状態のまま `completed` / `active` 扱いしないこと。
- 外部アップロード・有料 API・認証変更・破壊的操作は必ず人間の承認を求めること。
