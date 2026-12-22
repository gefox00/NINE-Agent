# VRChat Avatar Authoring

## 適用条件
Author and verify VRChat avatar structures (Descriptor, Humanoid, Expression Params/Menu, PhysBone, MA/NDMF) without uploading.

## 必要ツール
- `vcc_list_projects`
- `vrc_avatar_audit`
- `vrc_upload_guard`

## 権限要件
- `read_only`

## 実行手順と検証方法
1. 対象プロジェクト・環境・権限境界を事前確認する（既存 VCC プロジェクト・本番アバターは読み取り専用）。
2. 上記ツールを実行し、終了コード・コンパイルログ・実測メトリクスを取得する。
3. Never modify user VCC projects directly and always stop at vrc_upload_guard.
4. 失敗時は黙殺せず、原因・エラー分類・復旧手順を記録する。

## 成功条件 / エラー処理
- すべての必須検証チェックが実測で通過すること。
- 未検証または失敗状態のまま `completed` / `active` 扱いしないこと。
- 外部アップロード・有料 API・認証変更・破壊的操作は必ず人間の承認を求めること。
