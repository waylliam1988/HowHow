use crate::managed_process::{PREVIEW_TAIL_BYTES, preview_head};
use crate::session::ToolState;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
};

fn looks_binary(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if text.contains('\0') {
        return true;
    }
    let mut total = 0usize;
    let mut suspect = 0usize;
    for ch in text.chars() {
        total += 1;
        // 放行常见空白与 ANSI 转义符 \x1b，避免误杀彩色终端输出
        if ch == '\u{fffd}' || (ch.is_control() && !matches!(ch, '\n' | '\r' | '\t' | '\x1b')) {
            suspect += 1;
        }
    }
    suspect >= 16 && suspect * 10 >= total
}

pub(super) fn render(name: &str, state: &ToolState, result: &Value) -> Option<String> {
    if name == "run"
        && matches!(state, ToolState::Ok | ToolState::Error)
        && (result["error"].is_null() || result["error"]["code"] == "CommandFailed")
    {
        return run(result);
    }
    if !matches!(state, ToolState::Ok) || !result["error"].is_null() {
        return diagnostic(&result["error"]);
    }
    match name {
        "glob" => glob(result),
        "grep" => grep(result),
        "read_output" => read_output(result),
        _ => None,
    }
}

fn diagnostic(error: &Value) -> Option<String> {
    let code = error["code"].as_str()?;
    let message = error["message"].as_str()?;
    let mut text = format!("{code} · {message}");
    if let Some(details) = error["details"].as_str().map(str::trim)
        && !details.is_empty()
        && details != message.trim()
    {
        let _ = write!(text, "\n详细原因 {details}");
    }
    if let Some(index) = error["replacement_index"].as_u64() {
        let _ = write!(text, "\n第 {} 项替换（索引 {index}）", index + 1);
    }
    if let Some(paths) = error["candidates"].as_array() {
        for path in paths {
            let _ = write!(text, "\n候选路径 {}", path.as_str()?);
        }
    }
    if let Some(lines) = error["candidate_lines"].as_array() {
        let _ = write!(
            text,
            "\n候选行 {}",
            lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("、")
        );
    }
    if let Some(context) = error["context"].as_array() {
        for window in context {
            let _ = write!(
                text,
                "\n第 {}–{} 行\n{}",
                window["start_line"],
                window["end_line"],
                window["content"].as_str()?
            );
        }
    }
    if let Some(hint) = error["hint"].as_str() {
        let _ = write!(text, "\n{hint}");
    }
    if let Some(tool) = error["next_action"]["tool"].as_str() {
        let _ = write!(
            text,
            "\n下一步 {tool} {}",
            error["next_action"]["arguments"]
        );
    }
    Some(text)
}

fn run(result: &Value) -> Option<String> {
    let state = &result["state"];
    if state["kind"] != "finished" {
        return None;
    }
    let outcome = &state["outcome"];
    let status = match outcome["kind"].as_str()? {
        "exited" if outcome.get("code")?.is_null() => "未取得退出码".to_owned(),
        "exited" => format!("退出码 {}", outcome["code"].as_i64()?),
        "timed_out" => "已超时（长时间无输出且进程树无明显 CPU/磁盘活动，已终止）".to_owned(),
        "cancelled" => "已取消".to_owned(),
        _ => return None,
    };
    let output = &result["output"];
    let tail = output["tail"].as_str()?;
    let saved_bytes = output["saved_bytes"].as_u64()?;
    let truncated = output["truncated"].as_bool()?;
    let preview_cut = truncated || saved_bytes > tail.len() as u64;
    let head = output["preview_head"]
        .as_str()
        .map(preview_head)
        .filter(|head| preview_cut && !head.is_empty());
    let error = if result["error"].is_null() {
        ""
    } else {
        "CommandFailed · "
    };
    let mut content = format!("run · {error}{status}");
    if let Some(hint) = result["command_hint"].as_str() {
        let _ = write!(content, "\n[提示：{hint}]");
    }
    let binary = looks_binary(tail) || head.is_some_and(looks_binary);
    if binary {
        content.push_str("\n\n[输出疑似包含二进制或大量不可解码控制字符，已省略预览以避免污染上下文。如需检查请改用文本过滤命令。]");
    } else if let Some(head) = head {
        let tail_limit = if truncated {
            PREVIEW_TAIL_BYTES
        } else {
            PREVIEW_TAIL_BYTES.min((saved_bytes as usize).saturating_sub(head.len()))
        };
        let start = tail.ceil_char_boundary(tail.len().saturating_sub(tail_limit));
        let _ = write!(
            content,
            "\n\n{head}\n\n[中间输出已省略]\n\n{}",
            &tail[start..]
        );
    } else if tail.is_empty() {
        content.push_str("（无输出）");
    } else {
        content.push_str("\n\n");
        content.push_str(tail);
    }
    if !binary && preview_cut {
        let reason = if truncated {
            "输出超过留存上限，已保存日志不完整，可从留存窗口的起点查看。"
        } else if head.is_some() {
            "省略的中间内容已保存。"
        } else {
            "当前只显示日志末尾，前文已保存。"
        };
        let _ = write!(content, "\n\n[{reason}]");
        if saved_bytes > 0 {
            let offset = if truncated {
                0
            } else {
                head.map_or(0, str::len)
            };
            let next = serde_json::json!({"output_id":result["output_id"].as_str()?,
                                          "offset":offset,"limit":16384});
            let _ = write!(content, "\n[查看已留存日志：read_output {next}]");
        }
    }
    if !binary && output["encoding_loss"] == true {
        content.push_str("\n[部分日志字符无法按原编码解码。]");
    }
    if let Some(notice) = result["repeat_notice"].as_str() {
        let _ = write!(content, "\n\n[提示：{notice}]");
    }
    Some(content)
}

fn glob(result: &Value) -> Option<String> {
    let entries = result["entries"].as_array()?;
    let complete = result["complete"].as_bool()?;
    let mut content = String::new();
    for entry in entries {
        let path = entry["path"].as_str()?;
        match entry["kind"].as_str()? {
            "directory" => writeln!(content, "{}/", path.trim_end_matches('/')).ok()?,
            "file" => writeln!(content, "{path}").ok()?,
            _ => return None,
        }
    }
    if complete && entries.is_empty() {
        content.push_str("没有匹配的文件或目录");
    }
    if !complete {
        let reasons = result["truncation"]
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?
            .join("、");
        if !content.is_empty() {
            content.push('\n');
        }
        let action = result["next_action"]
            .as_str()
            .unwrap_or("请缩小 path 或 pattern。");
        let _ = write!(content, "[结果不完整（{reasons}）。{action}]");
    }
    Some(content)
}

fn grep(result: &Value) -> Option<String> {
    let matches = result["matches"].as_array()?;
    let complete = result["complete"].as_bool()?;
    let mut paths = Vec::new();
    let mut groups = HashMap::<&str, BTreeMap<u64, (&Value, bool)>>::new();
    for row in matches {
        let path = row["path"].as_str()?;
        let lines = groups.entry(path).or_insert_with(|| {
            paths.push(path);
            BTreeMap::new()
        });
        lines.insert(row["line"].as_u64()?, (row, true));
    }
    if let Some(windows) = result.get("context_windows") {
        for window in windows.as_array()? {
            let lines = groups.get_mut(window["path"].as_str()?)?;
            for row in window["lines"].as_array()? {
                lines.entry(row["line"].as_u64()?).or_insert((row, false));
            }
        }
    }
    let status = if complete {
        ""
    } else {
        "（搜索未完成）"
    };
    let mut content = format!("{} 条命中{status}", matches.len());
    if matches.is_empty() {
        if let Some(count) = result["scanned_files"].as_u64() {
            let _ = write!(content, "，已扫描 {count} 个文件");
        }
        if let Some(skipped) = result["skipped"].as_object() {
            for (reason, count) in skipped {
                let _ = write!(content, "\n跳过 {reason} {count} 项");
            }
        }
    }
    if complete
        && matches.is_empty()
        && result["regex"] == true
        && result["pattern"]
            .as_str()
            .is_some_and(|pattern| pattern.contains(['(', ')', '[', ']', '+', '$', '?', '*']))
    {
        content.push_str(
            "\n[当前按正则搜索（regex=true）。如需按字面匹配原样代码，请设 regex=false。]",
        );
    }
    for path in paths {
        let _ = write!(content, "\n\n{path}");
        let mut last = None;
        for (&line, &(row, matched)) in &groups[path] {
            if last.is_some_and(|last| line > last + 1) {
                content.push('\n');
            }
            let marker = if matched { '>' } else { '-' };
            let cut = if row["line_truncated"] == true {
                " [行已截断]"
            } else {
                ""
            };
            let _ = write!(
                content,
                "\n{marker} {line} {}{cut}",
                row["content"].as_str()?
            );
            last = Some(line);
        }
        if matches.len() <= 3 {
            let first = groups[path].iter().find(|(_, (_, matched))| *matched)?.0;
            let args = serde_json::json!({"path":path,"offset":first.saturating_sub(20).max(1),"limit":80});
            let _ = write!(content, "\n查看首处附近 read_file {args}");
        }
    }
    if let Some(reason) = result["truncation"].as_str() {
        let _ = write!(content, "\n\n[停止原因：{reason}]");
    }
    if let Some(errors) = result["errors"].as_array() {
        for error in errors {
            let _ = write!(content, "\n[扫描错误：{}]", error.as_str()?);
        }
    }
    if result["errors_truncated"] == true {
        content.push_str("\n[其余扫描错误已省略。]");
    }
    if result["context_truncated"] == true {
        content.push_str("\n[部分上下文行已省略。]");
    }
    if result["next"].is_object() {
        let _ = write!(content, "\n[续页：grep {}]", result["next"]);
    }
    Some(content)
}

fn read_output(result: &Value) -> Option<String> {
    let body = result["content"].as_str()?;
    let offset = result["offset"].as_u64()?;
    let total = result["total_bytes"].as_u64()?;
    let complete = result["complete"].as_bool()?;
    let mut content = if body.is_empty() {
        format!("read_output · 字节偏移 {offset} 处无内容，共留存 {total} 字节")
    } else if looks_binary(body) {
        let last = offset.checked_add(body.len() as u64)?.checked_sub(1)?;
        format!(
            "read_output · 字节 {offset}–{last}，共留存 {total} 字节\n\n[该片段疑似包含二进制或不可解码控制字符，已省略正文。]"
        )
    } else {
        let last = offset.checked_add(body.len() as u64)?.checked_sub(1)?;
        format!("read_output · 字节 {offset}–{last}，共留存 {total} 字节\n\n{body}")
    };
    if result["next"].is_object() {
        let _ = write!(content, "\n\n[续页：read_output {}]", result["next"]);
    } else if !complete {
        content.push_str("\n[暂无更多已保存内容。]");
    }
    if result["truncated"] == true {
        content.push_str("\n[输出超过留存上限，已保存日志不完整。]");
    }
    if let Some(notice) = result["notice"].as_str() {
        let _ = write!(content, "\n[{notice}]");
    }
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnostics_preserve_distinct_error_details() {
        let mut result = json!({"error":{"code":"ToolError","message":"read failed",
            "details":"read failed: permission denied"}});
        let text = render("read_file", &ToolState::Error, &result).expect("error receipt");
        assert!(text.contains("read failed: permission denied"));
        for details in ["", "read failed", "  read failed  "] {
            result["error"]["details"] = json!(details);
            assert_eq!(
                render("read_file", &ToolState::Error, &result).as_deref(),
                Some("ToolError · read failed")
            );
        }
    }

    #[test]
    fn run_validation_errors_use_text_with_or_without_state() {
        for code in ["InvalidCommand", "InvalidCwd", "OutsideProject", "ReadOnly"] {
            let mut result = json!({"error":{"code":code,"message":"invalid arguments"}});
            let expected = format!("{code} · invalid arguments");
            for state in [Value::Null, json!({"kind":"finished"})] {
                result["state"] = state;
                assert_eq!(
                    render("run", &ToolState::Error, &result).as_deref(),
                    Some(expected.as_str())
                );
            }
        }
    }

    #[test]
    fn command_outcomes_keep_silent_exits_and_only_link_to_retained_logs() {
        let mut command = json!({
            "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
            "output":{"tail":"","saved_bytes":0,"truncated":false},
            "output_id":"log-1","error":null,
        });
        assert_eq!(
            render("run", &ToolState::Ok, &command).expect("successful exit receipt"),
            "run · 退出码 0（无输出）"
        );
        command["error"] = json!({"code":"CommandFailed","message":"old detail"});
        command["state"]["outcome"]["code"] = json!(1);
        assert_eq!(
            render("run", &ToolState::Error, &command).expect("failed exit receipt"),
            "run · CommandFailed · 退出码 1（无输出）"
        );
        command["state"]["outcome"] = json!({"kind":"timed_out"});
        assert!(
            render("run", &ToolState::Error, &command)
                .expect("timeout receipt")
                .contains("已超时")
        );
        command["state"]["outcome"] = json!({"kind":"cancelled"});
        assert!(
            render("run", &ToolState::Error, &command)
                .expect("cancellation receipt")
                .contains("已取消")
        );
        command["output"] = json!({"tail":"stderr line\n","stderr_tail":"stderr line\n",
                                  "saved_bytes":8388608,"received_bytes":16777216,"truncated":true});
        let capped = render("run", &ToolState::Error, &command).expect("capped log receipt");
        assert_eq!(capped.matches("stderr line").count(), 1);
        assert!(capped.contains("已保存日志不完整") && capped.contains("log-1"));
        command["state"]["outcome"] = json!({"kind":"spawn_failed","message":"unavailable"});
        assert!(render("run", &ToolState::Error, &command).is_none());
    }

    #[test]
    fn search_projection_prefers_matches_and_preserves_positions_and_continuation() {
        let next = json!({"path":"src","pattern":"check","regex":true,"ignore_case":true,
                          "glob":"*.rs","context":2,"include_ignored":true,"offset":2,"limit":2});
        let result = json!({
            "complete":false,"truncation":"page_limit","context_truncated":true,
            "matches":[
                {"path":"src/z.rs","line":4,"content":"let check = \"\\n\";","line_truncated":true},
                {"path":"src/a.rs","line":2,"content":"check();"},
            ],
            "context_windows":[{"path":"src/z.rs","lines":[
                {"line":4,"content":"overlaps"},{"line":3,"content":"first"},{"line":5,"content":"last"}
            ]}],
            "next":next,
        });
        let wire = render("grep", &ToolState::Ok, &result).expect("search receipt");
        assert!(
            wire.contains("src/z.rs\n- 3 first\n> 4 let check = \"\\n\"; [行已截断]\n- 5 last")
        );
        assert!(
            wire.find("src/z.rs").expect("first path")
                < wire.find("src/a.rs").expect("second path")
        );
        assert!(!wire.contains("overlaps"));
        assert!(wire.contains("部分上下文行已省略"));
        assert!(wire.ends_with(&format!("[续页：grep {next}]")));
    }

    #[test]
    fn binary_output_is_redacted_while_ansi_and_minor_loss_stay_visible() {
        // ANSI 颜色码保持可见
        let ansi = json!({
            "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
            "output":{"tail":"\x1b[32mPASS\x1b[0m\n中文\n","saved_bytes":10,"truncated":false},
            "output_id":"log-ansi","error":null,
        });
        let ansi_receipt = render("run", &ToolState::Ok, &ansi).expect("ANSI receipt");
        assert!(ansi_receipt.contains("PASS"));
        assert!(ansi_receipt.contains("中文"));

        // 仅含 2 个 \u{fffd} 的普通日志保持可见
        let minor_loss = json!({
            "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
            "output":{"tail":"line1\n\u{fffd}\u{fffd}\nline3\n","saved_bytes":15,"truncated":false},
            "output_id":"log-loss","error":null,
        });
        let loss_receipt = render("run", &ToolState::Ok, &minor_loss).expect("minor loss receipt");
        assert!(loss_receipt.contains("line1"));
        assert!(loss_receipt.contains("line3"));

        // 含 '\0' 且本来会触发 preview_cut / encoding_loss 的 run 输出被省略，且不再引导 read_output
        let null_byte = json!({
            "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
            "output":{"tail":"before\0after","saved_bytes":10000,"truncated":true,"encoding_loss":true},
            "output_id":"log-null","error":null,
        });
        let null_receipt = render("run", &ToolState::Ok, &null_byte).expect("null byte receipt");
        assert!(null_receipt.contains("二进制"));
        assert!(!null_receipt.contains("before"));
        assert!(!null_receipt.contains("after"));
        assert!(!null_receipt.contains("read_output"));
        assert!(!null_receipt.contains("原编码"));

        // 含大量 \u{fffd} 的 run 输出被省略
        let many_replacements = json!({
            "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
            "output":{"tail":"\u{fffd}".repeat(40),"saved_bytes":40,"truncated":false},
            "output_id":"log-many","error":null,
        });
        let many_receipt =
            render("run", &ToolState::Ok, &many_replacements).expect("many replacements receipt");
        assert!(many_receipt.contains("二进制"));

        // 含 '\0' 的 read_output 片段正文被省略
        let null_read = json!({
            "content":"data\0more","offset":0,"total_bytes":10,"complete":true,
            "next":null,"truncated":false,"notice":null
        });
        let null_read_receipt =
            render("read_output", &ToolState::Ok, &null_read).expect("null read receipt");
        assert!(null_read_receipt.contains("二进制"));
        assert!(!null_read_receipt.contains("data"));
        assert!(!null_read_receipt.contains("more"));
    }

    #[test]
    fn historical_output_is_copied_without_decoding_and_keeps_its_original_cursor() {
        let body = r#"\r\n中\"xyz"#;
        let next = json!({"output_id":"original","offset":8 + body.len(),"limit":16});
        let result = json!({"output_id":"current-receipt","content":body,"offset":8,
            "total_bytes":32,"complete":false,"next":next,
            "notice":"历史正文不签发当前文件的读取授权。"});
        let wire =
            render("read_output", &ToolState::Ok, &result).expect("historical output receipt");
        assert!(wire.contains(&format!(
            "字节 8–{}，共留存 32 字节\n\n{body}",
            7 + body.len()
        )));
        assert!(wire.contains(&format!("[续页：read_output {next}]")));
        assert!(!wire.contains("current-receipt"));
        assert!(wire.contains("历史正文不签发当前文件的读取授权。"));
    }
}
