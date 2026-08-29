---
name: nippo
description: >
  ユーザーが日報・振り返り・作業まとめ・週報・自己評価を求めたときに、
  Snowflake CoCo / Claude Code / Codex のセッションログから日報・リフレクション・インサイトを生成する。
  $nippo と $nippo daily で日報、$nippo reflection で内省の問い、$nippo guide で学習支援、
  $nippo report で進捗報告、$nippo review で自己評価、$nippo insight で深い振り返り、
  $nippo trend で長期変化分析、$nippo plan で朝の行動実験、
  $nippo ledger で詰まりの累積集計と収束/発散判定を生成する。
  Rust バイナリ (nippo) でデータを収集する。
---

# Nippo

CoCo / Claude Code / Codex の作業セッションから日報・振り返りレポートを生成する。

## 入力

- mode: (省略可) `daily`, `brief`, `reflection`, `guide`, `report`, `review`, `insight`, `trend`, `plan`, `ledger`
- 日数: 省略可 (例: `$nippo 7`)
- プロジェクトフィルタ: 省略可
- ソース指定: `claude`, `codex`, `coco`, `all` のいずれか (省略時は auto)

例:

- `$nippo`
- `$nippo daily`
- `$nippo daily coco`
- `$nippo daily claude`
- `$nippo daily all`
- `$nippo review 90`

## ワークフロー

1. このリポジトリ内で実行している場合は `cargo run -q -p nippo -- collect ...` を優先する（グローバルインストールより新しい実装を使うため）
2. それ以外は `nippo collect ...` を使う
3. どちらも使えない場合は `cargo install nippo` でインストールするよう伝えて停止する
4. `daily` はデフォルトの日報モードのエイリアス
5. デフォルト source は `--source auto`。CoCo 環境では自動的に CoCo 履歴が選ばれる。明示的に `claude`, `codex`, `coco`, `all` を指定した場合はそれを `--source` に渡す
6. `brief` は summary 出力をそのまま保存して完了
7. `ledger` は `nippo collect` を呼ばない。`nippo ledger`（またはリポジトリ内なら `cargo run -q -p nippo -- ledger`）を実行し、`reports/nippo-*.md` の `## Unclear points` を横断パースして `reports/ledger.yaml` に累積し、CONVERGED / DIVERGENCE-SIGNAL / CONTINUE の判定を出力する。判定はそのままユーザーに伝え、過剰に解釈しない。`--export` を付けると繰り返し出現した General Fix Rule を `reports/ledger-export.md` に書き出す。これらは候補であり、AGENTS.md へのコピーは人間が取捨選択してから行うと伝える
8. `plan` は `nippo collect` を呼ばない。`reports/nippo-*.md` のうちファイル名の日付が最新のものを Read する。`reports/ledger.yaml` があれば Read し、未収束の繰り返しルールを候補材料にする。`${CLAUDE_SKILL_DIR}/docs/templates/plan-template.md` と `${CLAUDE_SKILL_DIR}/docs/reflection-theory.md` を Read し、実験候補を 1〜3 個だけ提示する。選択・理由・最初の一手の欄は空白のまま `reports/plan-YYYY-MM-DD.md` に保存し、パスを通知して完了
9. その他のモードは収集 JSON と対応するテンプレートを Read して生成する:
   - `${CLAUDE_SKILL_DIR}/docs/templates/nippo-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/reflection-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/guide-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/report-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/review-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/insight-template.md`
   - `${CLAUDE_SKILL_DIR}/docs/templates/trend-template.md`
10. `reflection`, `guide`, `insight`, `plan` は `${CLAUDE_SKILL_DIR}/docs/reflection-theory.md` も Read する
11. 日報（`daily` を含む）は `reports/nippo-YYYY-MM-DD.md` に保存。その他は `reports/{mode}-YYYY-MM-DD.md`。days > 1 なら `-Nd` を付与
12. 日報モードでは、収集した JSON を唯一の根拠にする。既存の `reports/nippo-YYYY-MM-DD.md` は読まない。あれば上書きする
13. 日報のヘッダと統計は `meta` と `stats` をそのまま使う。`meta.source`, `meta.total_sessions`, `stats.projects_worked_on`, `stats.tool_frequency` を推測で置き換えない
14. 日報生成後（`## Unclear points` セクションを含む）、`$nippo ledger` で詰まりを累積集計できることを一言案内する（自動では実行しない）
15. 保存パスと要点を簡潔に通知して完了

## モードのデフォルト期間

| モード | デフォルト期間 | 収集コマンド |
|--------|-------------|-------------|
| (省略) / daily | 1日 | `nippo collect --period today` |
| brief | 1日 | `nippo collect --period today --format summary` |
| reflection | 1日 | `nippo collect --period today` |
| guide | 1日 | `nippo collect --period today` |
| report | 7日 | `nippo collect --days 7 --stats-only` |
| review | 90日 | `nippo collect --days 90 --stats-only` |
| insight | 7日 | `nippo collect --days 7` |
| trend | 90日 | 期間を3等分し区間ごとに `--format summary` を3回 |
| plan | なし | 収集なし |
| ledger | なし | `nippo ledger` |

## ルール

- データ収集は `nippo` CLI のみ。**Python は絶対に使わない**
- `stats` の集計済みデータは直接引用する。再計算しない
- レポートは日本語で出力する
- 出力先は cwd の `reports/` 配下（なければ `mkdir -p reports`）
- 書籍・URL は紹介しない。概念名・検索キーワードを示す
- 日付境界は実行環境のローカルタイムゾーン基準
- CoCo 由来のレポートはトークン数（input_tokens / output_tokens）が 0 になる。数値を捏造せず、CoCo 履歴にはトークン情報が含まれないことを明示する
- source の解決やデータ欠損について質問されたら `${CLAUDE_SKILL_DIR}/docs/data-sources.md` を Read する
- 対象期間を記載する全モードで `meta.period.from` と `meta.period.to` を使い、実行日から日付を計算し直さない
- `decisions` を一部だけ載せる場合は「全N件中M件を記載」と明記する
- 現在の CoCo セッションはコレクターが除外するため、`meta` や `stats` から手作業でセッション数を引かない
- 日報本文のプロジェクト節は `stats.projects_worked_on` の順（`message_count` 降順）で選ぶ。上位 3〜5 プロジェクトは必ず個別に触れ、残りだけを `その他` にまとめる
