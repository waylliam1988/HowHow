use serde_json::{Value, json};

fn size(value: &Value) -> usize {
    value.to_string().chars().count()
}

fn common_prefix(first: &str, second: &str) -> usize {
    first
        .chars()
        .zip(second.chars())
        .take_while(|(left, right)| left == right)
        .map(|(character, _)| character.len_utf8())
        .sum()
}

fn line_template(lines: &[&str]) -> Value {
    let original = Value::String(lines.concat());
    if lines.len() < 4 {
        return original;
    }
    let prefix = lines.iter().skip(1).fold(lines[0], |prefix, line| {
        &prefix[..common_prefix(prefix, line)]
    });
    let tails: Vec<_> = lines.iter().map(|line| &line[prefix.len()..]).collect();
    let mut reversed: String = tails[0].chars().rev().collect();
    for tail in &tails[1..] {
        let candidate: String = tail.chars().rev().collect();
        reversed.truncate(common_prefix(&reversed, &candidate));
    }
    let suffix: String = reversed.chars().rev().collect();
    let values: Vec<_> = tails
        .iter()
        .map(|tail| &tail[..tail.len() - suffix.len()])
        .collect();
    let template = json!({"prefix":prefix,"values":values,"suffix":suffix});
    if size(&template) < size(&original) {
        template
    } else {
        original
    }
}

fn factor_lines(lines: &[&str]) -> Vec<Value> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut candidates = vec![vec![line_template(lines)]];
    if let Some((last, rest)) = lines.split_last().filter(|(_, rest)| rest.len() >= 4) {
        candidates.push(vec![line_template(rest), json!(last)]);
    }
    if lines.len() >= 8 {
        let (left, right) = lines.split_at(lines.len() / 2);
        candidates.push(
            factor_lines(left)
                .into_iter()
                .chain(factor_lines(right))
                .collect(),
        );
    }
    candidates
        .into_iter()
        .min_by_key(|parts| size(&json!(parts)))
        .unwrap_or_default()
}

fn encode_text(text: &str) -> Value {
    let original = json!(text);
    if text.chars().count() < 512 {
        return original;
    }
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let (mut index, mut pending) = (0, 0);
    let mut parts = Vec::new();
    while index < lines.len() {
        let end = index
            + lines[index..]
                .iter()
                .take_while(|line| **line == lines[index])
                .count();
        if end - index >= 3 {
            parts.extend(factor_lines(&lines[pending..index]));
            parts.push(json!({"repeat":end-index,"text":lines[index]}));
            pending = end;
        } else if end - pending >= 64 {
            parts.extend(factor_lines(&lines[pending..end]));
            pending = end;
        }
        index = end;
    }
    parts.extend(factor_lines(&lines[pending..]));
    let encoded = json!({
        "text_encoding":"Concatenate parts. Templates emit prefix+value+suffix for each value; repeats emit text count times.",
        "parts":parts,
    });
    if size(&encoded) * 5 < size(&original) * 4 {
        encoded
    } else {
        original
    }
}

pub(super) fn without_images(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(without_images).collect()),
        Value::Object(fields)
            if matches!(
                fields.get("type").and_then(Value::as_str),
                Some("image_url" | "input_image")
            ) =>
        {
            json!({"type":"image","note":"An image was attached. Visual content is retained in the original input, not in this text summary."})
        }
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key, without_images(value)))
                .collect(),
        ),
        value => value,
    }
}

pub(super) fn encode(value: &Value) -> Value {
    match value {
        Value::String(text) => encode_text(text),
        Value::Array(items) => Value::Array(items.iter().map(encode).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), encode(value)))
                .collect(),
        ),
        value => value.clone(),
    }
}
