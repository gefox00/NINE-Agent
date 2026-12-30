# M7-2 写真リアル系モデル候補調査（2026-12-29）

## 1. 現状（実測）

- SD.Next `http://192.168.0.20:7860/` の `/sdapi/v1/sd-models` は **56 件**。
- 内訳はほぼアニメ系（Pony / Illustrious / WAI / Anima / Kemono 等）。**写真リアル系チェックポイントは在庫なし**。
- `flux_dev` は在庫にあるが **使用禁止**（ピン留め指示）。
- 現在のアクティブ設定（`/sdapi/v1/options` 実測）:
  - `sd_model_checkpoint = v1-5-pruned-emaonly [6ce0161689]`
  - `diffusers_pipeline = Stable Diffusion 1.5`（SD 1.5 固定）
  - `sd_vae = vae-ft-mse-840000-ema-pruned.safetensors`
- R0.6（SD 1.5）評価: 合格 0/5（最高 42/80）。診断形質（背筋黒線・白い尾先・脚細長・マズル細長）の再現不可を確認済み。

## 2. 候補（Civitai API 実測）

### 候補 A: RealVisXL V5.0（推奨）

- Civitai ID: 139562 / type: Checkpoint / nsfw: false
- 推奨版: **V5.0 (BakedVAE)** — base: SDXL 1.0
  - `RealVisXL_V5.0_fp16.safetensors` — 6.46 GB
  - SHA-256: `6A35A7855770AE9820A3C931D4964C3817B6D9E3C6F9C4DABB5B3A94E5643B80`
- VAE は baked（別途 VAE 不要）。Lightning 版は steps 4–8 用で、診断形質の精細さには通常版（20–30 steps）の方が適する。
- 写真リアル系の定番。動物・毛並みの再現実績あり。

### 候補 B: Juggernaut XL（Ragnarok / XI）

- Civitai ID: 133005 / type: Checkpoint
- `JuggernautXL_Ragnarok_ByRunDiffusion.safetensors` — 6.62 GB
  - SHA-256: `DD08FA32F98D05A2443CA1419E46DF1575A0811F6E3B246D9DD47FF20F5EB66A`
- SDXL 1.0 ベースの汎用リアル系。VAE baked ではないため VAE 指定が必要な場合がある。

### 候補 C: Quantum Fox XL（狐特化・Lightning）

- Civitai ID: 488969 / type: Checkpoint / nsfw: false
- `Quantum Fox Realistic Art t1.safetensors` — 6.94 GB（6938819 KB）
  - SHA-256: `4EBAA0109ED82958A4832AA606B562B6E463285766AE83C54AB224CF4D429803`
- SDXL Lightning ベース、VAE baked。狐特化だが Lightning（低 steps）で診断形質の精細さが犠牲になる可能性あり。補助候補。

## 3. 導入手順（承認後）

1. 候補 A の fp16 を `I:\AIPLF\stable-diffusion-webui\models\Stable-diffusion\` に配置（Antigravity 側で DL）。
2. SHA-256 を上記と照合（不一致なら使用しない）。
3. SD.Next で `diffusers_pipeline` を **Stable Diffusion 1.5 から Autodetect（または SDXL）に戻す** — SDXL 系は SD 1.5 固定ではロードできない（R0.6 復旧時の実測知見）。
4. `sd_model_checkpoint` を RealVisXL V5.0 に切替（承認制）。
5. R0.7 生成: 1024×1024、DPM++ 2M、25–30 steps、CFG 5.0–7.0、seed 41–45、VLM 評価（基準 56/80）。

## 4. 制約

- `flux_dev` 使用禁止。モデル切替・`diffusers_pipeline` 変更は承認制。
- SD.Next は別ホスト（192.168.0.20）のため、ファイル配置・DL は Antigravity 側の作業。
- ライセンス: Civitai API のレスポンスに license フィールドは含まれなかったため、DL 時にモデルページのライセンス表示を Antigravity 側で確認すること。

## 5. 承認待ち

- [ ] 候補 A（RealVisXL V5.0 fp16）を採用するか
- [ ] DL・配置・切替の実行承認
