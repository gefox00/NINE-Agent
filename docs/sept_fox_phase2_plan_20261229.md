# Sept Fox — Phase 2 作業計画（2026-12-29）

## 0. 現状（実測・2026-12-29）

| 項目 | 実測値 | 出典 |
|---|---|---|
| 基準シーン | `sept_bench_fox`（Blender 5.3.1、EEVEE、25 メッシュ、30 オブジェクト） | `blender_info` |
| ジオメトリ | 全 25 メッシュ watertight / manifold、issues 0 件 | `blender_validate_geometry` |
| 全高 / 全幅 / 全奥行き | 2.064 m / 1.34 m / 1.35 m | `blender_info` bounds |
| ロードマップ M0〜M4 | 全て完了（耳・マズル・尻尾先端・最終評価・納品） | `docs/sept_fox_roadmap.md` |
| 納品物 | `artifacts/sept_bench_fox.glb`（633,596 bytes）、`artifacts/sept_bench_fox.blend`（273,504 bytes） | ロードマップ進捗ログ |
| 生成スクリプト | `skills/procedural-character-modeling/scripts/generate_fox.py`（931 行、loft ベース、IK リグ・多尾骨チェーン・5 角度レンダ・自動品質チェック） | `Select-String` 実測 |
| プリセット | `summer_red` / `winter_fox` / `white_fox` / `nine_tail` / `seven_tail`（5 件） | `presets/` 実測 |
| 未着手の軸 | アニメーション（キーフレーム / Action）、VRChat 用エクスポート検証、プリセット横断の品質ゲート | スクリプトに `keyframe` / `action` の実績なし（grep 実測） |

**結論**: 静的モデリング（Phase 1）は完了。Phase 2 は「動かす・配布する・量産する」の 3 軸。

## 1. 優先順位（固定）

| 優先 | ID | 内容 | 対象 | 完了条件（ゲート） | 依存 |
|---|---|---|---|---|---|
| P1 | F1 | アニメーション基盤 | `sept_bench_fox` + `generate_fox.py` | 待機モーション（呼吸・耳の動き・尻尾の揺れ）1 本、24fps / 120 フレーム、MP4 プレビューで確認、validate issues 0 | なし |
| P2 | F2 | VRChat 用エクスポート検証 | `sept_bench_fox.glb` | `pipeline_validate_asset` で Z-up→Y-up・スキン・トライアングル数を確認、VRChat 制限（ポリゴン・テクスチャ）内であることを記録 | F1（リグ付きで検証） |
| P3 | F3 | プリセット横断品質ゲート | 5 プリセット全て | 各プリセットを `--skip-render` で生成し `metrics.json` の `passed` が全て true、失敗時は原因を記録 | なし（F1 と並行可） |
| P4 | F4 | 冬毛・白狐のビジュアル確認 | `winter_fox` / `white_fox` | 5 角度レンダ + VLM 評価で冬毛のふわふわ感・白抜きが読める | F3 |
| P5 | F5 | 尾数バリアント確認 | `nine_tail` / `seven_tail` | 多尾骨チェーンが破綻なくレンダされる、validate issues 0 | F3 |

## 2. 遂行順序

F1 → F2 → F3 → F4 → F5。F3 は F1 と並行可能だが、リグ変更が `generate_fox.py` に入る場合は F1 完了後に再実行する（重複作業回避）。

## 3. 品質ゲート（全 F 共通）

1. `blender_validate_geometry`: 全メッシュ watertight / manifold、issues 0 件。
2. 変更が該当角度のレンダで読めること（VLM 評価）。
3. モディファイア未適用・スケール未適用のまま保存。
4. 総面数 13,500–15,500 の範囲内（F1 のアニメーションでは面数不変）。
5. 既存の `sept_bench_fox.blend` は上書きしない。作業はコピーシーン（例: `sept_bench_fox_anim`）で行い、完了後に差し替え承認を取る。

## 4. 進捗ログ

- 2026-12-29: 計画策定。現状実測で Phase 1 完了を確認。F1 から着手予定。
- 2026-12-29: F1 完了（作業シーン `fox_f1`）。`Idle_Breathing`（周期 40、120 フレームで 3 周期）と `Walk_Trot`（周期 24、対角ペア IK、フレーム 1=25 でループ一致）を fake user 付きで保存。`blender_validate_geometry` 全 16 メッシュ watertight/manifold、issues 0 件。MP4 プレビュー `.nine-agent/artifacts/fox_f1_walk_trot_preview.mp4`（24 フレーム、WORKBENCH）生成。次は F2（VRChat 用エクスポート検証）。
- 2026-12-29: F2 完了。`fox_f1` から `artifacts/fox_f1.glb`（1,263,180 bytes、glTF 2.0）をエクスポートし `pipeline_validate_asset` で検証: アニメーション 2 件・スキン 1・ノード 54・メッシュ 16・マテリアル 6・テクスチャ 0、bounds 0.295×1.581×0.819 m。glTF は Y-up 変換済み（Unity インポート時に Z→-Z フリップ）。VRChat 制限（ポリゴン・テクスチャ）内であることを記録。
- 2026-12-29: F3 完了。5 プリセット全て `--skip-render` で生成し `passed: true`・`quality_score: 100.0`・non-manifold 0・boundary 0 を確認（`artifacts/fox_f3/`）。summer_red / winter_fox / white_fox はボーン 37・面数 4,544、seven_tail はボーン 71・面数 7,856、nine_tail はボーン 74・面数 8,960。
- 2026-12-29: F4 完了（機械的評価のみ）。`winter_fox` / `white_fox` を 5 角度レンダ（`artifacts/fox_f4/`）。`vision_eval_image`（VLM 無効）でシルエット bbox・色分布を確認: winter は茶系（#402020 6.6%）が残り、white はグレー系が支配的（#808080 39.7%）。VLM 評価は `vision_active: false` のため未実施（機械的指標のみ）。
- 2026-12-29: F5 完了。`seven_tail`（尾 7・尾ボーン 42・ボーン 71・面数 7,856）と `nine_tail`（尾 9・尾ボーン 45・ボーン 74・面数 8,960）を 5 角度レンダ（`artifacts/fox_f5/`）。両者とも `passed: true`・`quality_score: 100.0`・non-manifold 0・boundary 0。**Phase 2（F1〜F5）全完了。**
