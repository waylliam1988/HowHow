use crate::provider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TokenCounting {
    #[serde(rename = "estimated_utf8_bytes_plus_message_overhead")]
    LegacyBytes,
    #[serde(rename = "estimated_ascii_4_non_ascii_utf8_2_plus_overhead")]
    Estimated,
    #[serde(rename = "koboldcpp_chat_template")]
    KoboldTemplate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestBudget {
    pub input_tokens: usize,
    pub counting: TokenCounting,
    pub capacity: usize,
    pub output_reserve: usize,
    pub safety_margin: usize,
    pub hard_input_limit: usize,
    pub trigger: usize,
}

pub fn measure_request(connection: &provider::Connection, request: &Value) -> RequestBudget {
    // Estimate content, not tokenizer/template parity. ASCII code averages several bytes/token;
    // CJK and non-ASCII get a larger allowance. Structural overhead remains explicit.
    let input_tokens = estimate_value(request)
        + request["messages"]
            .as_array()
            .map_or(0, |messages| messages.len() * 32)
        + 128;
    let safety_margin = (connection.context_capacity / 100).clamp(512, 4096);
    let reserve = (connection.context_capacity / 8)
        .clamp(8192, 32_768)
        .min(connection.context_capacity / 2)
        .max(connection.max_output_tokens + safety_margin);
    let hard_input_limit = connection.context_capacity.saturating_sub(reserve);
    RequestBudget {
        input_tokens,
        counting: TokenCounting::Estimated,
        capacity: connection.context_capacity,
        output_reserve: connection.max_output_tokens,
        safety_margin,
        hard_input_limit,
        trigger: hard_input_limit,
    }
}

impl RequestBudget {
    pub fn output_reduction_trigger(&self) -> usize {
        self.hard_input_limit * 3 / 5
    }

    pub fn recent_tokens(&self, fixed_input_tokens: usize) -> usize {
        (self.capacity / 8)
            .clamp(12_000, 32_000)
            .min(self.hard_input_limit.saturating_sub(fixed_input_tokens) / 2)
    }
}

fn image_count(value: &Value) -> usize {
    match value {
        Value::Object(fields)
            if fields.get("type").and_then(Value::as_str) == Some("image_url") =>
        {
            1
        }
        Value::Object(fields) => fields.values().map(image_count).sum(),
        Value::Array(items) => items.iter().map(image_count).sum(),
        _ => 0,
    }
}
pub(crate) fn has_images(value: &Value) -> bool {
    image_count(value) > 0
}

pub(crate) fn estimate_value(value: &Value) -> usize {
    fn remove_image_data(value: &mut Value) {
        match value {
            Value::Object(fields)
                if fields.get("type").and_then(Value::as_str) == Some("image_url") =>
            {
                fields.remove("image_url");
            }
            Value::Object(fields) => fields.values_mut().for_each(remove_image_data),
            Value::Array(items) => items.iter_mut().for_each(remove_image_data),
            _ => {}
        }
    }
    let count = image_count(value);
    let projection = (count > 0).then(|| {
        let mut copy = value.clone();
        remove_image_data(&mut copy);
        copy
    });
    serde_json::to_string(projection.as_ref().unwrap_or(value)).map_or(usize::MAX / 2, |text| {
        let ascii = text.bytes().filter(u8::is_ascii).count();
        // Encoded image bytes are transport, not text tokens. This is a conservative
        // vision allowance, explicitly estimated; provider token counts still take priority.
        ascii.div_ceil(4) + (text.len() - ascii).div_ceil(2) + count * 8192
    })
}
