//! Snowflake CoCo (Cortex Code) セッションのパーサ。
//!
//! ~/.snowflake/cortex/conversations/ 以下のファイルペアを読み取る。
//!   <session_id>.json          — メタデータ（タイトル・working_directory など）
//!   <session_id>.history.jsonl — メッセージ列（role / content）
//!
//! サブエージェントセッション（subagent_type が null 以外）はデフォルトで除外する。

use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::filter::DateFilter;
use crate::session::{ParsedAssistantEntry, ParsedUserEntry, RawSession};

// ---------------------------------------------------------------------------
// メタデータ型（<session_id>.json）
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SessionMeta {
    session_id: Option<String>,
    working_directory: Option<String>,
    git_branch: Option<String>,
    /// null なら main セッション、設定あればサブエージェント
    subagent_type: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// history.jsonl の行型
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct HistoryLine {
    role: Option<String>,
    #[serde(default)]
    content: Vec<ContentBlock>,
    user_sent_time: Option<String>,
    assistant_sent_time: Option<String>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    block_type: Option<String>,
    /// type == "text" の場合
    text: Option<String>,
    /// true なら実際のユーザー入力。false はシステム注入。
    #[serde(default)]
    is_user_prompt: bool,
    /// type == "tool_use" の場合（CoCo 固有の入れ子構造）
    tool_use: Option<ToolUsePayload>,
}

/// CoCo の tool_use ブロックは `block.tool_use.name` という入れ子になっている
#[derive(Deserialize)]
struct ToolUsePayload {
    name: Option<String>,
    input: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// セッションファイルの探索
// ---------------------------------------------------------------------------

pub struct SessionFile {
    pub meta_path: PathBuf,
    pub history_path: PathBuf,
    pub mtime: SystemTime,
}

/// ~/.snowflake/cortex/conversations/ 以下のファイルペアを探索する。
/// *.history.jsonl があり、対応する *.json が存在するものを返す。
pub fn discover_session_files(cortex_dir: &Path) -> Result<Vec<SessionFile>> {
    let conv_dir = cortex_dir.join("conversations");
    if !conv_dir.exists() {
        anyhow::bail!(
            "CoCo のセッションデータが見つかりません: {}\n\n\
             Snowflake CoCo (Cortex Code) を使用すると、\n\
             セッションデータが自動的にこのディレクトリに保存されます。\n\
             カスタムディレクトリを指定する場合は --cortex-dir オプションを使用してください。",
            conv_dir.display()
        );
    }

    let mut files = Vec::new();
    for entry in fs::read_dir(&conv_dir).context("conversations ディレクトリの読み取りに失敗")? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        // *.history.jsonl をキーとして、対応する *.json とペアにする
        let Some(session_id) = file_name.strip_suffix(".history.jsonl") else {
            continue;
        };

        let meta_path = conv_dir.join(format!("{session_id}.json"));
        if !meta_path.exists() {
            continue;
        }

        let metadata = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);

        files.push(SessionFile {
            meta_path,
            history_path: path,
            mtime,
        });
    }

    Ok(files)
}

// ---------------------------------------------------------------------------
// パース処理
// ---------------------------------------------------------------------------

const MAX_PROMPT_LEN: usize = 500;

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max).collect();
        format!("{truncated}...")
    }
}

fn extract_project_from_dir(dir: &str) -> String {
    Path::new(dir)
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.to_string())
}

/// サブエージェントセッションかどうか判定する。
/// subagent_type が null または存在しない場合は main セッション（false）。
fn is_subagent(meta: &SessionMeta) -> bool {
    match &meta.subagent_type {
        None => false,
        Some(v) => !v.is_null(),
    }
}

/// 1つのセッションペアをパースして RawSession を返す。
/// フィルタを通過するエントリがなければ None。
pub fn parse_session_pair(
    meta_path: &Path,
    history_path: &Path,
    filter: &DateFilter,
) -> Result<Option<RawSession>> {
    let meta_content = fs::read_to_string(meta_path)
        .with_context(|| format!("メタデータ読み取り失敗: {}", meta_path.display()))?;
    let meta: SessionMeta = match serde_json::from_str(&meta_content) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };

    // サブエージェントセッションは除外
    if is_subagent(&meta) {
        return Ok(None);
    }

    let session_id = meta.session_id.clone().unwrap_or_else(|| {
        meta_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    });

    let project = meta
        .working_directory
        .as_deref()
        .map(extract_project_from_dir)
        .unwrap_or_default();

    let project_path = meta.working_directory.clone().unwrap_or_default();
    let git_branch = meta.git_branch.clone();

    let file = File::open(history_path)
        .with_context(|| format!("history 読み取り失敗: {}", history_path.display()))?;
    let reader = BufReader::new(file);

    let mut user_entries = Vec::new();
    let mut assistant_entries = Vec::new();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        if line.trim().is_empty() {
            continue;
        }

        let msg: HistoryLine = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(_) => continue,
        };

        match msg.role.as_deref() {
            Some("user") => {
                let ts = msg.user_sent_time.clone().unwrap_or_default();
                // タイムスタンプがある場合のみ期間フィルタを適用
                if !ts.is_empty() && !filter.matches(&ts) {
                    continue;
                }

                // is_user_prompt: true のブロックだけが実際のユーザー入力
                let texts: Vec<&str> = msg
                    .content
                    .iter()
                    .filter(|b| b.is_user_prompt && b.block_type.as_deref() == Some("text"))
                    .filter_map(|b| b.text.as_deref())
                    .filter(|t| !t.trim().is_empty())
                    .collect();

                if texts.is_empty() {
                    continue;
                }

                let text = truncate(&texts.join("\n"), MAX_PROMPT_LEN);
                user_entries.push(ParsedUserEntry { timestamp: ts, text });
            }
            Some("assistant") => {
                let ts = msg.assistant_sent_time.clone().unwrap_or_default();
                if !ts.is_empty() && !filter.matches(&ts) {
                    continue;
                }

                let mut tool_uses = Vec::new();
                let mut file_paths = Vec::new();

                for block in &msg.content {
                    if block.block_type.as_deref() != Some("tool_use") {
                        continue;
                    }
                    if let Some(tu) = &block.tool_use
                        && let Some(name) = &tu.name
                    {
                        tool_uses.push(name.clone());

                        // ファイル操作系ツールからパスを抽出
                        if matches!(name.as_str(), "read" | "write" | "edit" | "glob" | "grep") {
                            if let Some(input) = &tu.input {
                                if let Some(fp) = input.get("file_path").and_then(|v| v.as_str()) {
                                    file_paths.push(fp.to_string());
                                }
                                if let Some(fp) = input.get("path").and_then(|v| v.as_str()) {
                                    file_paths.push(fp.to_string());
                                }
                            }
                        }
                    }
                }

                // CoCo の history.jsonl にはトークン情報がないため 0 で初期化
                assistant_entries.push(ParsedAssistantEntry {
                    timestamp: ts,
                    message_count: 1,
                    tool_uses,
                    input_tokens: 0,
                    output_tokens: 0,
                    file_paths,
                });
            }
            _ => {}
        }
    }

    if user_entries.is_empty() && assistant_entries.is_empty() {
        return Ok(None);
    }

    Ok(Some(RawSession {
        session_id,
        project,
        project_path,
        git_branch,
        user_entries,
        assistant_entries,
    }))
}

// ---------------------------------------------------------------------------
// 並列収集
// ---------------------------------------------------------------------------

pub fn collect_sessions(cortex_dir: &Path, filter: &DateFilter) -> Result<Vec<RawSession>> {
    let files = discover_session_files(cortex_dir)?;

    let cutoff = filter.mtime_cutoff();
    let candidates: Vec<&SessionFile> = files
        .iter()
        .filter(|f| cutoff.map(|c| f.mtime >= c).unwrap_or(true))
        .collect();

    let sessions: Vec<RawSession> = candidates
        .par_iter()
        .filter_map(|sf| {
            parse_session_pair(&sf.meta_path, &sf.history_path, filter)
                .ok()
                .flatten()
        })
        .collect();

    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn write_file(dir: &std::path::Path, name: &str, content: &str) {
        let path = dir.join(name);
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(content.as_bytes()).unwrap();
    }

    fn make_conv_dir(tmp: &TempDir) -> PathBuf {
        let conv = tmp.path().join("conversations");
        fs::create_dir_all(&conv).unwrap();
        conv
    }

    #[test]
    fn excludes_subagent_sessions() {
        let tmp = TempDir::new().unwrap();
        let conv = make_conv_dir(&tmp);
        let sid = "test-sub-001";

        write_file(
            &conv,
            &format!("{sid}.json"),
            r#"{"session_id":"test-sub-001","working_directory":"/tmp/proj","subagent_type":"Explore"}"#,
        );
        write_file(
            &conv,
            &format!("{sid}.history.jsonl"),
            r#"{"role":"user","content":[{"type":"text","text":"hello","is_user_prompt":true}],"user_sent_time":"2026-08-29T10:00:00Z"}"#,
        );

        let filter = DateFilter::from_days(0);
        let result = parse_session_pair(
            &conv.join(format!("{sid}.json")),
            &conv.join(format!("{sid}.history.jsonl")),
            &filter,
        )
        .unwrap();
        assert!(result.is_none(), "サブエージェントセッションは除外されるべき");
    }

    #[test]
    fn includes_main_session_with_null_subagent_type() {
        let tmp = TempDir::new().unwrap();
        let conv = make_conv_dir(&tmp);
        let sid = "test-main-001";

        write_file(
            &conv,
            &format!("{sid}.json"),
            r#"{"session_id":"test-main-001","working_directory":"/tmp/myproject","subagent_type":null}"#,
        );
        write_file(
            &conv,
            &format!("{sid}.history.jsonl"),
            r#"{"role":"user","content":[{"type":"text","text":"実装してほしい","is_user_prompt":true}],"user_sent_time":"2026-08-29T10:00:00Z"}"#,
        );

        let filter = DateFilter::from_days(0);
        let result = parse_session_pair(
            &conv.join(format!("{sid}.json")),
            &conv.join(format!("{sid}.history.jsonl")),
            &filter,
        )
        .unwrap();
        assert!(result.is_some());
        let session = result.unwrap();
        assert_eq!(session.session_id, "test-main-001");
        assert_eq!(session.project, "myproject");
        assert_eq!(session.user_entries.len(), 1);
        assert_eq!(session.user_entries[0].text, "実装してほしい");
    }

    #[test]
    fn filters_out_system_injection_blocks() {
        let tmp = TempDir::new().unwrap();
        let conv = make_conv_dir(&tmp);
        let sid = "test-noise-001";

        write_file(
            &conv,
            &format!("{sid}.json"),
            r#"{"session_id":"test-noise-001","working_directory":"/tmp/proj","subagent_type":null}"#,
        );
        // is_user_prompt: false のブロックはシステム注入 → 除外される
        let jsonl = concat!(
            r#"{"role":"user","content":["#,
            r#"{"type":"text","text":"<system-reminder>...</system-reminder>","is_user_prompt":false},"#,
            r#"{"type":"text","text":"実際の依頼","is_user_prompt":true}"#,
            r#"],"user_sent_time":"2026-08-29T10:00:00Z"}"#,
        );
        write_file(&conv, &format!("{sid}.history.jsonl"), jsonl);

        let filter = DateFilter::from_days(0);
        let result = parse_session_pair(
            &conv.join(format!("{sid}.json")),
            &conv.join(format!("{sid}.history.jsonl")),
            &filter,
        )
        .unwrap()
        .unwrap();

        assert_eq!(result.user_entries.len(), 1);
        assert_eq!(result.user_entries[0].text, "実際の依頼");
    }

    #[test]
    fn extracts_tool_uses_from_assistant() {
        let tmp = TempDir::new().unwrap();
        let conv = make_conv_dir(&tmp);
        let sid = "test-tools-001";

        write_file(
            &conv,
            &format!("{sid}.json"),
            r#"{"session_id":"test-tools-001","working_directory":"/tmp/proj","subagent_type":null}"#,
        );
        let jsonl = concat!(
            "{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"作って\",\"is_user_prompt\":true}],\"user_sent_time\":\"2026-08-29T10:00:00Z\"}\n",
            "{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"tool_use\":{\"name\":\"bash\",\"input\":{}}}],\"assistant_sent_time\":\"2026-08-29T10:01:00Z\"}\n",
        );
        write_file(&conv, &format!("{sid}.history.jsonl"), jsonl);

        let filter = DateFilter::from_days(0);
        let result = parse_session_pair(
            &conv.join(format!("{sid}.json")),
            &conv.join(format!("{sid}.history.jsonl")),
            &filter,
        )
        .unwrap()
        .unwrap();

        assert_eq!(result.assistant_entries.len(), 1);
        assert_eq!(result.assistant_entries[0].tool_uses, vec!["bash"]);
    }
}
