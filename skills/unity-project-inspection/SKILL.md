# Unity Project Inspection

## 適用条件
Detect installed Unity Editors and inspect project version, packages, VRChat SDKs, and VCC protection status read-only.

## 必要ツール
- `unity_detect_env`
- `vcc_list_projects`

## 権限要件
- `read_only`

## 実行手順と検証方法
1. 対象プロジェクト・環境・権限境界を事前確認する（既存 VCC プロジェクト・本番アバターは読み取り専用）。
2. 上記ツールを実行し、終了コード・コンパイルログ・実測メトリクスを取得する。
3. Inspect project before any edit; never auto-upgrade existing projects.
4. 失敗時は黙殺せず、原因・エラー分類・復旧手順を記録する。

## 成功条件 / エラー処理
- すべての必須検証チェックが実測で通過すること。
- 未検証または失敗状態のまま `completed` / `active` 扱いしないこと。
- 外部アップロード・有料 API・認証変更・破壊的操作は必ず人間の承認を求めること。
