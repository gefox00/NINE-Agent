# Sept Fox — 完成ロードマップ

基準仕様: `docs/sept_fox_completion_spec.md`（現状=実測 / 目標=推測定義）
シーン: `sept_bench_fox`（Blender 5.3.1、正面 270° = −Y 側、25メッシュ）
原則: 1マイルストーン = 1パーツ群の変更 → レンダ確認 → ジオメトリ検証 → 次へ。過剰分割しない（総面数 13,500–15,500）。

## マイルストーン

| ID | 内容 | 対象 | 完了条件（ゲート） | 状態 |
|---|---|---|---|---|
| M0 | 基準確定 | 全体 | 仕様書・ロードマップ作成、現状実測記録 | ✅ 完了 |
| M1 | 耳を尖らせる | EarL/R, EarInnerL/R | 高さ 0.62–0.68 / 幅 0.26–0.28、正面270°で尖りが読める、validate issues 0 | ✅ 完了 |
| M2 | マズルを細長く伸ばす | Muzzle, Nose | Y 0.50–0.56 / X 0.30–0.34、鼻が先端に接地、正面で読める、validate issues 0 | ✅ 完了 |
| M3 | 尻尾の黒い先の境界明確化 | TailTip（+TailUpper接合） | 先端1/3がDarkで境界が読める、側面/背面レンダで確認、validate issues 0 | ✅ 完了 |
| M4 | 最終評価・納品 | 全体 | 正面270°+側面+背面 VLM評価、総面数 13,500–15,500、validate 全clean、.blend/.glb エクスポート | ✅ 完了 |

## 遂行順序（固定）

M0 → M1 → M2 → M3 → M4。M1〜M3 は順序を入れ替えない（耳→顔→尻尾の優先順位は仕様 §5 と一致）。

## 品質ゲート（全M共通）

1. `blender_validate_geometry`: 全メッシュ watertight / manifold、issues 0 件
2. 変更パーツが該当角度のレンダで読めること（VLM評価）
3. モディファイア未適用・スケール未適用のまま保存
4. 総面数 13,500–15,500 の範囲内

## 進捗ログ

- M0: 仕様書 `docs/sept_fox_completion_spec.md` 作成済み（現状実測: 全高1.978m、25メッシュ、12,928頂点、13,322面）。
- M1: ✅ 完了。EarL/R 0.27×0.65m（目標 0.26–0.28 / 0.62–0.68）、正面270° VLM で尖りが読める、validate issues 0。
- M2: ✅ 完了。Muzzle 0.328×0.53×0.352m（目標 X 0.30–0.34 / Y 0.50–0.56 / Z 0.32–0.36）、鼻が先端に接地、正面270° VLM で読める、validate issues 0。
- M3: ✅ 完了。TailTip の未適用スケールを適用し、TailUpper（GreyFur）との境界を明確化。背面 90° VLM で黒い先端が読める、validate 全 25 メッシュ clean（issues 0）。
- M4: ✅ 完了。正面270°・側面0°・背面90° VLM 評価で耳/目/鼻/マズル/胸の白抜き/尻尾の黒い先端を確認。総面数 13,612（目標 13,500–15,500 内）、validate 全 25 メッシュ clean。エクスポート: `artifacts/sept_bench_fox.glb`（633,596 bytes、artifact_validate valid）、`artifacts/sept_bench_fox.blend`（273,504 bytes）。
