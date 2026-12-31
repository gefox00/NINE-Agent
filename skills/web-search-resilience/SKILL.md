# Web Search Resilience

## 適用条件
- `web_search` / `rag_research` / `search_status` を使う全ての調査作業。
- 検索が 0 件・全プロバイダ失敗・`All search providers failed` を返した場合の診断・復旧。
- 汎用・技術・コード検索（学術検索は arXiv/OpenAlex が主軸で別扱い）。

## 権限要件
- 読み取り専用。`BRAVE_API_KEY` / `TAVILY_API_KEY` の設定、Docker コンテナの再起動・設定変更、外部アップロードは**必ず人間の承認**を得ること。
- プロセス終了はイメージ名一括終了禁止。所有権確認済みの対象のみ回収する。

## 1. クエリ規律（主因対策）

長文クエリは各プロバイダの上限で 400/422 になる。**検索前に必ず短縮する**。

| プロバイダ | 上限（実測） | 対応 |
|---|---|---|
| GitHub | 256 文字 | 256 文字以内に切り詰め |
| Zenn | 100 文字 | 100 文字以内 |
| MDN | 200 文字 | 200 文字以内 |
| その他汎用 | 目安 150 文字 | 150 文字以内を既定 |

手順:
1. まず 100〜150 文字の短いクエリで検索する。
2. 0 件なら、キーワードを 1〜2 語に絞った別クエリで再試行する（長文を繰り返さない）。
3. `kind` を明示する: `general` / `tech` / `code` / `academic` / `image` / `modeling_3d`。`academic` は arXiv → OpenAlex が先頭で最も安定する。
4. `providers` フィルタで特定プロバイダだけを試す場合は、その上限に合わせる。

## 2. プロバイダ期待順序（参考）

- General/Tech/Code: searxng → brave → tavily → (kind 別) github/qiita/zenn/stackoverflow/mdn/huggingface/hacker_news → duckduckgo_html
- Academic: arxiv → openalex → searxng → brave → tavily → huggingface → hacker_news → wikipedia
- Image/Modeling3d: wikimedia_commons → wikipedia_images → wikipedia → searxng → brave → tavily

Brave/Tavily は API キー未設定時は自動スキップされる（失敗ではない）。`search_status` の `configured: false` は正常状態として扱う。

## 3. SearXNG 診断（ホストポート vs コンテナ内）

SearXNG が `parse_error: EOF while parsing a value at line 1 column 0`（空応答）や 0 件の場合は、以下を順に確認する。

1. `search_status` で searxng の `circuit_state` / `last_error_kind` / `last_error_message` を確認する。
2. ホスト側到達性: `Test-NetConnection -ComputerName 127.0.0.1 -Port 18080` と `curl.exe -sS -m 15 "http://127.0.0.1:18080/search?q=test&format=json&categories=general"`。
3. コンテナ状態: `docker ps --filter "name=nine-searxng" --format "{{.Names}} {{.Status}} {{.Ports}}"` と `docker inspect nine-searxng --format "{{.State.Status}} running={{.State.Running}} ports={{json .NetworkSettings.Ports}}"`。
4. コンテナ内応答: `docker exec nine-searxng python3 -c "import urllib.request; print(urllib.request.urlopen('http://127.0.0.1:8080/search?q=test&format=json&categories=general', timeout=12).read()[:200])"`。
5. ログ: `docker logs --tail 20 nine-searxng` でエンジン登録エラー（`SEARXNG_CONTACT_URL` 未設定等）・CAPTCHA・429 を確認する。

判定:
- ホスト側 `False` / `HTTP 000` だがコンテナ内は応答 → **ポート転送障害**。コードは `detect_transport()` で HTTP 不可時に `DockerExec` へフォールバックする設計だが、空応答時はフォールバック経路も要確認。復旧（コンテナ再起動・`SEARXNG_URL` 明示設定）は承認制。
- コンテナ内でも `results: []` で `unresponsive_engines` に CAPTCHA/429 → 上流エンジンの制限。待機・別プロバイダへ逃がす。バイパスしない。
- `SEARXNG_CONTACT_URL` 未設定で wikipedia/wikidata/osm が登録失敗 → 設定追加は承認制。

## 4. フォールバックと報告

1. 汎用検索が失敗したら、まず短いクエリで再試行する。
2. それでも失敗したら `kind=academic`（arXiv/OpenAlex）や `providers=["github"]` 等の単一プロバイダで切り分ける。
3. 全プロバイダ失敗時は黙殺せず、プロバイダ別に `last_error_kind` / `last_error_message` を報告し、「未検証」と明記する。成功したプロバイダの結果だけを根拠にする。
4. `search_status` の `healthy_count` は未設定プロバイダも含むため、実効健全性は `total_requests` / `total_successes` で判断する。

## 成功条件 / エラー処理
- 短いクエリで少なくとも 1 プロバイダから実測結果が返ること。
- SearXNG 障害時はホスト側とコンテナ内のどちらで落ちているかを実測で区別して報告すること。
- 未検証・失敗状態のまま `completed` / `active` 扱いしないこと。
- 有料 API キーの設定・Docker 設定変更・コンテナ再起動は必ず人間の承認を求めること。
