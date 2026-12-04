use super::*;
use serde_json::json;

#[test]
fn bounded_actual_preview_has_disjoint_utf8_head_and_tail() {
    for target in 8188..=8204 {
        for unit in ["x", "中", "🙂"] {
            let log = format!("HEAD{}TAIL", unit.repeat(target / unit.len()));
            let start = log.ceil_char_boundary(log.len().saturating_sub(8192));
            let tail = &log[start..];
            for truncated in [false, true] {
                let result = json!({
                    "state":{"kind":"finished","outcome":{"kind":"exited","code":0}},
                    "output_id":"fixture","output":{"preview_head":log,"tail":tail,"saved_bytes":log.len(),"truncated":truncated}
                });
                let rendered = run(&result).expect("finished log preview");
                if start == 0 && !truncated {
                    assert_eq!(rendered, format!("run · 退出码 0\n\n{log}"));
                    continue;
                }
                let (header, after) = rendered
                    .split_once("\n\n[中间输出已省略]\n\n")
                    .expect("head and tail");
                let head = header.split_once("\n\n").expect("head").1;
                let end = after.split_once("\n\n[").expect("tail and footer").0;
                assert!(log.starts_with(head) && log.ends_with(end));
                assert!(head.len() <= 2048 && end.len() <= 6144);
                if !truncated {
                    assert!(head.len() + end.len() <= log.len());
                }
                let expected_offset = if truncated { 0 } else { head.len() };
                assert!(rendered.contains(&format!("\"offset\":{expected_offset}")));
            }
        }
    }
}
