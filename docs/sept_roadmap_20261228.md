# SEPT 作業ロードマップ（2026-12-28 再開時点）

## 現状（実測）
- 狐ベンチモデル M0〜M4: 完了（`docs/sept_fox_roadmap.md` 参照）。
- `mesh-qa` スキル: `valid: true`、エラーなし。`scripts/` 未同梱が唯一の実害だった。
- 未コミット変更: 多数（`Cargo.lock`、`sept.rs`、`main.rs`、`nine-web` アセット等）。コミット／プッシュは未実施（承認制）。

## マイルストーン
| ID | 内容 | 状態 |
|---|---|---|
| M5-1 | mesh-qa 自己完結化: `scripts/render_glb_workbench.py` を `skills/mesh-qa/scripts/` に同梱し、SKILL.md / manifest の参照パスを更新 | ✅ 完了（ハッシュ一致確認、`scripts/` 警告解消） |
| M5-2 | mesh-qa の任意推奨ディレクトリ（references/examples/tests/knowledge）整備 | 未着手（警告のみ、エラーではない。必要時に追加） |
| M5-3 | 未コミット変更の棚卸し・コミット | 承認待ち（勝手にコミット／プッシュしない） |
| M5-4 | 狐モデル M4 以降の仕上げ（色グラデーション: 胸の白抜き・尾先の黒・内耳のピンク、露出再確認） | 指示待ち |

## 完了条件
- M5-1: `skill_validate mesh-qa` で `scripts/` 警告が消え、コピー先と元ファイルのハッシュが一致すること。✅
- M5-3: ナインの明示承認後にのみコミット。
- M5-4: CYCLES_CPU 正面 270° レンダで VLM が実際に評価した記録があること（未ロード時は `evaluated: false` と正直に報告）。

## 制約
- GPL-3.0 コードの取り込み禁止（AGENTS.md）。
- 実行中のエージェント自身からは再起動しない。コード変更後は別 PowerShell で `.\scripts\restart_nine_agent.ps1`。
- SD.Next `flux_dev` 使用禁止・モデル切替承認制。
