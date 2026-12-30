# SEPT Lantern — 仕様書

- シーン: `sept_lantern`（`.nine-agent/blender/sept_lantern.blend`）
- Blender 5.3.1、24fps、フレーム 1〜120
- 全体寸法: 340×340×675 mm（実測 bounds）

## マイルストーン達成状況

| ID | 内容 | 状態 |
|---|---|---|
| L1 | 詳細化（芯・燃料タンク・縁・煙突・足4・Bevel） | 完了 |
| L2 | 材質・照明（ガラス Transmission、炎 Emission、暖色 Key/Fill） | 完了 |
| L3 | 炎のゆらぎアニメーション（scale/rotation、周期12f） | 完了（材質ノードへのキーフレームは Blender 5.3 で不可のため炎オブジェクト側のみ） |
| L4 | 検証・納品 | 完了 |

## 検証（実測）

- `blender_validate_geometry`: 18 メッシュ全て watertight / manifold、issues 0
- CYCLES_CPU レンダ: `.nine-agent/artifacts/sept_lantern_final.png`（768×512、64 samples）
- エクスポート: `artifacts/sept_lantern.glb`（132,364 bytes）、`artifacts/sept_lantern.stl`（95,984 bytes）

## 既知の制約

- 炎のピボットは中心（底面固定ではない）。振幅は小さい。
- ガラスは Transmission + Alpha の近似表現。
- STL は全パーツ統合の単一ソリッドではない（パーツ別メッシュの集合）。
