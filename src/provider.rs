//! OpenAI Chat Completions boundary: SSE framing and stable tool-call identities.
use crate::errors::ErrorCode;

use crate::session::{Block, BlockContent, BlockId, ToolState};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Connection {
    pub base_url: String,
    pub model: String,
    #[serde(skip)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub context_capacity: usize,
    #[serde(default)]
    pub context_capacity_detected: bool,
    #[serde(default)]
    pub max_output_tokens: usize,
    #[serde(default)]
    pub model_output_limit: Option<usize>,
    #[serde(default)]
    pub service_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default)]
    pub reasoning: crate::models::Reasoning,
    #[serde(default)]
    pub reasoning_capability: crate::models::Capability,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub retry: RetryPolicy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    ChatCompletions,
    Messages,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RetryPolicy {
    #[serde(default)]
    pub mode: RetryMode,
    #[serde(default)]
    pub retries: u8,
    #[serde(default)]
    pub initial_delay_ms: u64,
    #[serde(default)]
    pub maximum_delay_ms: Option<u64>,
    #[serde(default)]
    pub jitter_percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable_codes: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryMode {
    #[default]
    Transient,
    All,
}

#[derive(Debug, thiserror::Error)]
#[error("ProviderHttp {status}: {detail}")]
struct HttpFailure {
    status: u16,
    detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "status", rename_all = "snake_case")]
pub enum ProviderFailure {
    Http(u16),
    Transport,
    Timeout,
    IncompleteStream,
    EmptyResponse,
    StreamClosed,
}

impl ProviderFailure {
    pub fn from_error(error: &anyhow::Error) -> Option<Self> {
        if let Some(failure) = error.downcast_ref::<HttpFailure>() {
            return Some(Self::Http(failure.status));
        }
        Some(
            match error.downcast_ref::<crate::errors::OperatorError>()?.code {
                ErrorCode::ProviderTimeout => Self::Timeout,
                ErrorCode::ProviderTransport => Self::Transport,
                ErrorCode::IncompleteStream => Self::IncompleteStream,
                ErrorCode::EmptyResponse => Self::EmptyResponse,
                ErrorCode::StreamClosed => Self::StreamClosed,
                _ => return None,
            },
        )
    }

    pub fn can_retry(self) -> bool {
        matches!(
            self,
            Self::Http(429 | 500..=599)
                | Self::Transport
                | Self::Timeout
                | Self::IncompleteStream
                | Self::EmptyResponse
                | Self::StreamClosed
        )
    }
}

impl RetryPolicy {
    fn allows(&self, failure: Option<ProviderFailure>) -> bool {
        if self.mode == RetryMode::All {
            return true;
        }
        let (code, server_error) = match failure {
            Some(ProviderFailure::Transport) => ("TRANSPORT".to_owned(), false),
            Some(ProviderFailure::Timeout) => ("TIMEOUT".to_owned(), false),
            Some(ProviderFailure::Http(status)) => {
                (status.to_string(), (500..600).contains(&status))
            }
            _ => return false,
        };
        match &self.retryable_codes {
            Some(codes) => {
                codes.contains(&code) || (server_error && codes.iter().any(|item| item == "5XX"))
            }
            None => matches!(code.as_str(), "TRANSPORT" | "TIMEOUT" | "429") || server_error,
        }
    }

    fn delay(&self, attempt: u8) -> u64 {
        let cap = self.maximum_delay_ms.unwrap_or(10_000);
        let delay = (self.initial_delay_ms.max(100) * (1u64 << attempt)).min(cap);
        if self.jitter_percent == 0 {
            return delay;
        }
        let spread = delay * u64::from(self.jitter_percent) / 100;
        let sample =
            u128::from_le_bytes(*uuid::Uuid::new_v4().as_bytes()) % u128::from(2 * spread + 1);
        (delay - spread + sample as u64).min(cap)
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Timing {
    pub first_token_ms: Option<u64>,
    pub decode_ms: Option<u64>,
    pub retries: Vec<RetryAttempt>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RetryAttempt {
    pub elapsed_ms: u64,
    pub delay_ms: u64,
    pub error: String,
}

impl Connection {
    pub fn validate(&mut self) -> anyhow::Result<()> {
        self.base_url = self.base_url.trim_end_matches('/').to_owned();
        let url = reqwest::Url::parse(&self.base_url)?;
        crate::errors::require(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            ErrorCode::InvalidConnection,
            "地址无效",
        )?;
        let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
        let local = host == "localhost"
            || match host.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
                Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
                Err(_) => false,
            };
        crate::errors::require(
            local,
            ErrorCode::LocalModelOnly,
            "模型连接仅支持 localhost 或局域网私有 IP。使用云端模型时，请填写本机或局域网代理地址。",
        )?;
        crate::errors::require(
            !self.model.trim().is_empty(),
            ErrorCode::MissingModel,
            "请选择模型",
        )?;
        crate::errors::require(
            self.retry.retries <= 5
                && self.retry.initial_delay_ms <= 10_000
                && self
                    .retry
                    .maximum_delay_ms
                    .is_none_or(|delay| (100..=60_000).contains(&delay))
                && self.retry.jitter_percent <= 100
                && self.retry.retryable_codes.as_ref().is_none_or(|codes| {
                    !codes.is_empty()
                        && codes.len() <= 32
                        && codes.iter().all(|code| {
                            matches!(code.as_str(), "TRANSPORT" | "TIMEOUT" | "5XX")
                                || code
                                    .parse::<u16>()
                                    .is_ok_and(|status| (400..=599).contains(&status))
                        })
                }),
            ErrorCode::InvalidRetry,
            "最多重试 5 次，初始等待最多 10 秒，最大等待 100 毫秒至 60 秒。",
        )?;
        crate::errors::require(
            self.context_capacity == 0 || (2048..=2_097_152).contains(&self.context_capacity),
            ErrorCode::InvalidCapacity,
            "上下文容量应为 2048 到 2097152 token",
        )?;
        Ok(())
    }

    pub fn update_output_budget(&mut self) {
        use crate::models::Reasoning;
        let target = match self.reasoning {
            Reasoning::High | Reasoning::Xhigh | Reasoning::Max | Reasoning::On => 8192,
            _ => 4096,
        };
        self.max_output_tokens = target
            .min(self.context_capacity / 4)
            .min(self.model_output_limit.unwrap_or(target));
    }

    pub fn select_model(&mut self, model: String) {
        if self.model != model {
            self.model = model;
            self.context_capacity = 0;
            self.context_capacity_detected = false;
        }
    }

    pub fn endpoint(&self, suffix: &str) -> String {
        format!("{}/{}", self.base_url, suffix.trim_start_matches('/'))
    }

    pub fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.protocol == Protocol::Messages {
            let request = request.header("anthropic-version", "2023-06-01");
            return if let Some(key) = &self.api_key {
                request.header("x-api-key", key)
            } else {
                request
            };
        }
        if let Some(key) = &self.api_key {
            request.bearer_auth(key)
        } else {
            request
        }
    }
}

pub async fn capture_connection(
    client: &reqwest::Client,
    mut connection: Connection,
) -> anyhow::Result<Connection> {
    connection.validate()?;
    let descriptor = crate::models::inspect(client, &connection)
        .await?
        .into_iter()
        .find(|model| model.id == connection.model)
        .ok_or_else(|| crate::errors::error(ErrorCode::ModelNotFound, "服务未列出所选模型"))?;
    connection.service_version = descriptor.service_version;
    connection.vision = descriptor.vision;
    connection.reasoning_capability = descriptor.capability;
    connection.model_output_limit = descriptor.output_limit;
    connection.context_capacity_detected = descriptor.context_capacity.is_some();
    if let Some(capacity) = descriptor.context_capacity {
        connection.context_capacity = capacity;
    }
    crate::errors::require(
        connection.context_capacity > 0,
        ErrorCode::ContextCapacityRequired,
        "服务未报告上下文容量，请填写实际容量",
    )?;
    connection.update_output_budget();
    crate::errors::require(
        connection
            .reasoning_capability
            .accepts(connection.reasoning),
        ErrorCode::UnsupportedReasoning,
        "当前模型或服务没有提供这个思考档位，请重新选择",
    )?;
    Ok(connection)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Generation {
    pub blocks: Vec<Block>,
    pub finish_reason: Option<String>,
    pub usage: Option<Value>,
}

impl Generation {
    pub fn tool_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|block| matches!(block.content, BlockContent::Tool { .. }))
            .count()
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|block| match &block.content {
                BlockContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn finish_generation(&mut self) -> anyhow::Result<()> {
        crate::errors::require(
            !self.blocks.is_empty(),
            ErrorCode::EmptyResponse,
            "模型没有返回内容",
        )?;
        crate::errors::require(
            self.finish_reason.is_some(),
            ErrorCode::StreamClosed,
            "模型连接提前结束",
        )?;
        crate::errors::require(
            matches!(self.finish_reason.as_deref(), Some("stop" | "tool_calls")),
            ErrorCode::IncompleteGeneration,
            "生成截断或缺少结束标记，未执行工具",
        )?;
        for block in &self.blocks {
            if let BlockContent::Tool { call_id, name, .. } = &block.content {
                crate::errors::require(
                    !call_id.is_empty() && !name.is_empty(),
                    ErrorCode::InvalidToolIdentity,
                    "工具调用缺少 ID 或名称，未执行",
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Accumulator {
    pub generation: Generation,
    calls: BTreeMap<u64, usize>,
}

impl Accumulator {
    fn finish(mut self) -> anyhow::Result<Generation> {
        self.generation.finish_generation()?;
        let indexed_positions: Vec<_> = self.calls.into_values().collect();
        if !indexed_positions.is_sorted() {
            // Keep text and reasoning in their original slots, and order only tool blocks.
            let mut tool_slots = indexed_positions.clone();
            tool_slots.sort_unstable();
            let ordered_tools: Vec<_> = indexed_positions
                .into_iter()
                .map(|position| self.generation.blocks[position].clone())
                .collect();
            for (slot, tool) in tool_slots.into_iter().zip(ordered_tools) {
                self.generation.blocks[slot] = tool;
            }
        }
        Ok(self.generation)
    }

    fn append_text(&mut self, text: &str, reasoning: bool) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.generation.blocks.last_mut() {
            match &mut last.content {
                BlockContent::Text { text: current } if !reasoning => {
                    current.push_str(text);
                    return;
                }
                BlockContent::Reasoning { text: current } if reasoning => {
                    current.push_str(text);
                    return;
                }
                _ => {}
            }
        }
        self.generation.blocks.push(Block {
            id: BlockId::new(),
            content: if reasoning {
                BlockContent::Reasoning {
                    text: text.to_owned(),
                }
            } else {
                BlockContent::Text {
                    text: text.to_owned(),
                }
            },
        });
    }

    pub fn push_chunk(&mut self, value: Value) -> anyhow::Result<()> {
        if !value["usage"].is_null() {
            self.generation.usage = Some(value["usage"].clone());
        }
        if let Some(error) = value.get("error") {
            return Err(crate::errors::error(
                ErrorCode::ProviderError,
                format!("{error}"),
            ));
        }
        let Some(choices) = value["choices"].as_array() else {
            return Err(crate::errors::error(
                ErrorCode::InvalidStream,
                "choices 必须为数组",
            ));
        };
        let Some(choice) = choices.first() else {
            return Ok(());
        };
        crate::errors::require(
            choice["index"].as_u64().unwrap_or(0) == 0,
            ErrorCode::InvalidStream,
            "多候选不支持",
        )?;
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.generation.finish_reason = Some(reason.to_owned());
        }
        let Some(delta) = choice["delta"].as_object() else {
            return Ok(());
        };
        // preserve_order retains wire order when a provider combines distinct content in one delta.
        for (kind, fragment) in delta {
            match kind.as_str() {
                "content" | "reasoning_content" | "reasoning" | "thinking" => {
                    if fragment.is_null() {
                        continue;
                    }
                    let text = fragment.as_str().ok_or_else(|| {
                        crate::errors::error(ErrorCode::InvalidStream, "文本分片不是字符串")
                    })?;
                    self.append_text(text, kind != "content");
                }
                "tool_calls" => {
                    if fragment.is_null() {
                        continue;
                    }
                    for call in fragment.as_array().ok_or_else(|| {
                        crate::errors::error(ErrorCode::InvalidStream, "tool_calls 不是数组")
                    })? {
                        self.merge_call(call)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn merge_call(&mut self, call: &Value) -> anyhow::Result<()> {
        let identity =
            call.get("id")
                .filter(|value| !value.is_null())
                .map(|value| {
                    value.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
                        crate::errors::error(ErrorCode::InvalidToolIdentity, "ID 无效")
                    })
                })
                .transpose()?;
        let index = match call.get("index") {
            Some(index) if !index.is_null() => index.as_u64().ok_or_else(|| {
                crate::errors::error(ErrorCode::InvalidToolIdentity, "index 无效")
            })?,
            _ => {
                let known = identity.and_then(|id| {
                    self.calls.iter().find_map(|(index, position)| {
                        match &self.generation.blocks[*position].content {
                            BlockContent::Tool { call_id, .. } if call_id == id => Some(*index),
                            _ => None,
                        }
                    })
                });
                match (known, identity, self.calls.len()) {
                    (Some(index), _, _) => index,
                    (None, Some(_), _) => self.calls.keys().last().map_or(0, |index| index + 1),
                    (None, None, 1) => {
                        *self
                            .calls
                            .first_key_value()
                            .ok_or_else(|| {
                                crate::errors::error(
                                    ErrorCode::InvalidToolIdentity,
                                    "InvalidToolIdentity",
                                )
                            })?
                            .0
                    }
                    _ => {
                        return Err(crate::errors::error(
                            ErrorCode::AmbiguousToolIdentity,
                            "分片缺少可定位的 ID/index",
                        ));
                    }
                }
            }
        };
        crate::errors::require(index < 64, ErrorCode::TooManyTools, "单批工具超过限制")?;
        if let Some(id) = identity {
            for (other_index, position) in &self.calls {
                if let BlockContent::Tool { call_id, .. } =
                    &self.generation.blocks[*position].content
                {
                    crate::errors::require(
                        *other_index == index || call_id != id,
                        ErrorCode::InvalidToolIdentity,
                        "同一 ID 被用于不同调用",
                    )?;
                }
            }
        }
        let position = *self.calls.entry(index).or_insert_with(|| {
            let position = self.generation.blocks.len();
            self.generation.blocks.push(Block {
                id: BlockId::new(),
                content: BlockContent::Tool {
                    metadata: Default::default(),
                    call_id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                    state: ToolState::Preparing,
                    result: None,
                    output_id: None,
                    timing: None,
                },
            });
            position
        });
        if let BlockContent::Tool {
            call_id,
            name,
            arguments,
            ..
        } = &mut self.generation.blocks[position].content
        {
            if let Some(id) = identity {
                crate::errors::require(
                    call_id.is_empty() || call_id == id,
                    ErrorCode::InvalidToolIdentity,
                    "分片改变了调用 ID",
                )?;
                *call_id = id.to_owned();
            }
            if let Some(function) = call.get("function").filter(|value| !value.is_null()) {
                crate::errors::require(
                    function.is_object(),
                    ErrorCode::InvalidToolArguments,
                    "function 不是对象",
                )?;
                for (key, target) in [("name", name), ("arguments", arguments)] {
                    if let Some(fragment) = function.get(key).filter(|value| !value.is_null()) {
                        target.push_str(fragment.as_str().ok_or_else(|| {
                            crate::errors::error(ErrorCode::InvalidToolArguments, "分片不是字符串")
                        })?);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Count the complete chat/template payload only when the running service proves this contract.
/// Metadata/tokenizer requests have no generation or tool side effects.
pub async fn count_request(
    client: &reqwest::Client,
    connection: &Connection,
    request: &Value,
) -> anyhow::Result<Option<usize>> {
    let known = connection
        .service_version
        .as_deref()
        .is_some_and(|version| version.starts_with("KoboldCpp "));
    if !known
        || reqwest::Url::parse(&connection.base_url)?
            .path()
            .trim_end_matches('/')
            != "/v1"
    {
        return Ok(None);
    }
    let root = connection.base_url.trim_end_matches("/v1");
    let response = client
        .get(format!("{root}/api/v1/model"))
        .timeout(Duration::from_secs(2))
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let value: Value = response.error_for_status()?.json().await?;
    let Some(model) = value["result"].as_str() else {
        return Ok(None);
    };
    crate::errors::require(
        model == connection.model,
        ErrorCode::ModelChanged,
        "本地服务已换模型，请重新选择；未发送的补充仍保留",
    )?;
    let maximum: Value = client
        .get(format!("{root}/api/extra/true_max_context_length"))
        .timeout(Duration::from_secs(2))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    crate::errors::require(
        maximum["value"]
            .as_u64()
            .is_some_and(|capacity| capacity >= connection.context_capacity as u64),
        ErrorCode::ModelCapacityChanged,
        "本地服务缩小了上下文容量，下一轮会自动使用新值。未发送的补充已保留。",
    )?;
    let response = client
        .post(format!("{root}/api/extra/tokencount"))
        .timeout(Duration::from_secs(5))
        .json(request)
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let value: Value = response.error_for_status()?.json().await?;
    let count = value["value"]
        .as_u64()
        .filter(|count| *count > 0)
        .ok_or_else(|| {
            crate::errors::error(
                ErrorCode::TokenCountFailed,
                "本地服务没有返回有效的请求 token 数，未发送生成请求。",
            )
        })?;
    Ok(Some(usize::try_from(count)?))
}

const FIRST_TOKEN_TIMEOUT: Duration = Duration::from_secs(300);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(30);

fn timeout_error(has_first_token: bool) -> anyhow::Error {
    let message = if has_first_token {
        "模型流式输出超过 120 秒无新内容"
    } else {
        "等待模型首个输出超过 300 秒"
    };
    crate::errors::error(ErrorCode::ProviderTimeout, message)
}

fn stream_wait_budget(
    has_first_token: bool,
    attempt_elapsed: Duration,
    idle_elapsed: Duration,
) -> Option<Duration> {
    let remaining = if has_first_token {
        STREAM_IDLE_TIMEOUT.saturating_sub(idle_elapsed)
    } else {
        FIRST_TOKEN_TIMEOUT.saturating_sub(attempt_elapsed)
    };
    (!remaining.is_zero()).then_some(remaining)
}

/// Progress is broadcast from memory; the caller persists settlement. The final value is authoritative.
pub async fn stream_generation(
    client: &reqwest::Client,
    connection: &Connection,
    request: Value,
    cancel: &CancellationToken,
    updates: mpsc::Sender<Generation>,
    timing: &tokio::sync::Mutex<Timing>,
) -> anyhow::Result<Generation> {
    let started = Instant::now();
    let request = if connection.protocol == Protocol::Messages {
        crate::anthropic::request(&request)
    } else {
        request
    };
    for attempt in 0.. {
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(crate::errors::error(ErrorCode::Cancelled, "已停止")),
            result = stream_inner(client, connection, &request, &updates, started, timing) => result,
        };
        let Some(error) = result.as_ref().err() else {
            return result;
        };
        let mut telemetry = timing.lock().await;
        if telemetry.first_token_ms.is_some()
            || attempt >= connection.retry.retries
            || !connection.retry.allows(ProviderFailure::from_error(error))
        {
            return result;
        }
        let delay = connection.retry.delay(attempt);
        telemetry.retries.push(RetryAttempt {
            elapsed_ms: started.elapsed().as_millis() as u64,
            delay_ms: delay,
            error: error.to_string(),
        });
        drop(telemetry);
        tokio::select! {
            _ = cancel.cancelled() => return Err(crate::errors::error(ErrorCode::Cancelled, "已停止")),
            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
        }
    }
    unreachable!()
}

async fn stream_inner(
    client: &reqwest::Client,
    connection: &Connection,
    request: &Value,
    updates: &mpsc::Sender<Generation>,
    started: Instant,
    timing: &tokio::sync::Mutex<Timing>,
) -> anyhow::Result<Generation> {
    let attempt_started = Instant::now();
    let protocol = connection.protocol;
    let response = tokio::time::timeout(
        FIRST_TOKEN_TIMEOUT,
        connection
            .authorize(
                client.post(connection.endpoint(if protocol == Protocol::Messages {
                    "messages"
                } else {
                    "chat/completions"
                })),
            )
            .json(request)
            .send(),
    )
    .await
    .map_err(|_| timeout_error(false))?
    .map_err(|error| crate::errors::error(ErrorCode::ProviderTransport, format!("{error}")))?;
    if !response.status().is_success() {
        let status = response.status();
        let mut body = response.bytes_stream();
        let mut bytes = Vec::new();
        let timed_out = match tokio::time::timeout(ERROR_BODY_TIMEOUT, async {
            while let Some(chunk) = body.next().await {
                let chunk = chunk?;
                bytes.extend_from_slice(&chunk[..chunk.len().min(8192 - bytes.len())]);
                if bytes.len() >= 8192 {
                    break;
                }
            }
            Ok::<_, reqwest::Error>(())
        })
        .await
        {
            Ok(result) => {
                result?;
                false
            }
            Err(_) => true,
        };
        let detail = if timed_out && bytes.is_empty() {
            "读取错误正文超时".to_owned()
        } else {
            let detail = String::from_utf8_lossy(&bytes);
            match connection.api_key.as_deref().filter(|key| !key.is_empty()) {
                Some(key) => detail.replace(key, "[已隐藏]"),
                None => detail.into_owned(),
            }
        };
        return Err(HttpFailure {
            status: status.as_u16(),
            detail,
        }
        .into());
    }
    let mut body = response.bytes_stream();
    let mut pending = Vec::new();
    let mut event_data = String::new();
    let mut accumulator = Accumulator::default();
    let mut messages = crate::anthropic::Events::default();
    let mut first = None;
    let mut last = None;
    let mut message_stopped = false;
    let mut total_bytes = 0usize;
    let mut last_update = Instant::now() - Duration::from_secs(1);
    let mut last_progress = Instant::now();
    loop {
        let wait = stream_wait_budget(
            first.is_some(),
            attempt_started.elapsed(),
            last_progress.elapsed(),
        )
        .ok_or_else(|| timeout_error(first.is_some()))?;
        let Some(chunk) = tokio::time::timeout(wait, body.next())
            .await
            .map_err(|_| timeout_error(first.is_some()))?
        else {
            break;
        };
        let chunk = chunk.map_err(|error| {
            crate::errors::error(ErrorCode::ProviderTransport, format!("{error}"))
        })?;
        total_bytes += chunk.len();
        crate::errors::require(
            total_bytes <= 16 * 1024 * 1024,
            ErrorCode::StreamTooLarge,
            "模型流超过 16 MiB",
        )?;
        pending.extend_from_slice(&chunk);
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8(pending.drain(..=end).collect())?;
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !event_data.is_empty() {
                    let data = event_data.trim_end_matches('\n');
                    if data == "[DONE]" {
                        timing.lock().await.decode_ms = first
                            .zip(last)
                            .map(|(first, last): (u64, u64)| last.saturating_sub(first));
                        return accumulator.finish();
                    }
                    let event: Value = serde_json::from_str(data)?;
                    if protocol == Protocol::Messages && event["type"] == "message_stop" {
                        message_stopped = true;
                    }
                    if protocol == Protocol::Messages
                        && event["type"] == "content_block_stop"
                        && let Some(position) = event["index"]
                            .as_u64()
                            .and_then(|index| accumulator.calls.get(&index))
                        && let BlockContent::Tool { arguments, .. } =
                            &mut accumulator.generation.blocks[*position].content
                        && arguments.is_empty()
                    {
                        arguments.push_str("{}");
                    }
                    let chunk = if protocol == Protocol::Messages {
                        messages.translate(event)
                    } else {
                        Some(event)
                    };
                    event_data.clear();
                    let Some(chunk) = chunk else {
                        continue;
                    };
                    if chunk["choices"][0]["delta"]
                        .as_object()
                        .is_some_and(|delta| {
                            delta.iter().any(|(name, value)| {
                                matches!(
                                    name.as_str(),
                                    "content"
                                        | "reasoning_content"
                                        | "thinking"
                                        | "reasoning"
                                        | "tool_calls"
                                ) && (value.as_str().is_some_and(|text| !text.is_empty())
                                    || value.as_array().is_some_and(|calls| !calls.is_empty()))
                            })
                        })
                    {
                        last = Some(started.elapsed().as_millis() as u64);
                        last_progress = Instant::now();
                        if first.is_none() {
                            first = last;
                            timing.lock().await.first_token_ms = first;
                        }
                    }
                    if last_update.elapsed() >= Duration::from_millis(35) {
                        accumulator.push_chunk(chunk)?;
                        updates.send(accumulator.generation.clone()).await?;
                        last_update = Instant::now();
                    } else {
                        accumulator.push_chunk(chunk)?;
                    }
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                event_data.push_str(data.strip_prefix(' ').unwrap_or(data));
                event_data.push('\n');
            }
        }
    }
    crate::errors::require(
        pending.is_empty() && event_data.is_empty(),
        ErrorCode::IncompleteStream,
        "连接在事件中途结束，未执行工具",
    )?;
    crate::errors::require(
        protocol != Protocol::Messages || message_stopped,
        ErrorCode::IncompleteStream,
        "Messages 缺少结束事件。",
    )?;
    timing.lock().await.decode_ms = first
        .zip(last)
        .map(|(first, last)| last.saturating_sub(first));
    accumulator.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSet {
    None,
    Full,
    ReadOnly,
    FullVision,
    ReadOnlyVision,
}

impl ToolSet {
    pub fn with_vision(self, enabled: bool) -> Self {
        match (self, enabled) {
            (Self::Full, true) => Self::FullVision,
            (Self::ReadOnly, true) => Self::ReadOnlyVision,
            _ => self,
        }
    }

    pub fn for_session(session: &crate::session::Session) -> Self {
        if session.experience.permission == Some(crate::experience::PermissionPreset::ReadOnly) {
            Self::ReadOnly
        } else {
            Self::Full
        }
    }
}

fn merge_adjacent_users(messages: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(messages.len());
    let parts = |content: Value| match content {
        Value::Array(parts) => parts,
        Value::String(text) => vec![json!({"type":"text","text":text})],
        _ => Vec::new(),
    };
    for mut message in messages {
        if let Some(previous) = merged.last_mut()
            && previous["role"] == "user"
            && message["role"] == "user"
            && (crate::context::has_images(previous) || crate::context::has_images(&message))
        {
            let mut content = parts(previous["content"].take());
            content.extend(parts(message["content"].take()));
            previous["content"] = Value::Array(content);
        } else {
            merged.push(message);
        }
    }
    merged
}

pub fn request(connection: &Connection, messages: Vec<Value>, tools: ToolSet) -> Value {
    let messages = merge_adjacent_users(messages);
    let mut body = json!({"model": connection.model, "messages": messages,
        "max_tokens": connection.max_output_tokens, "stream": true,
        "stream_options":{"include_usage":true}, "temperature": 0.2});
    crate::models::apply(&mut body, connection);
    if tools != ToolSet::None {
        body["tools"] = tool_schemas(tools);
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(false);
    }
    body
}

pub fn tool_schemas(set: ToolSet) -> Value {
    if set == ToolSet::None {
        return json!([]);
    }
    let mut tools = crate::files::tool_schemas()
        .as_array()
        .cloned()
        .unwrap_or_default();
    if matches!(set, ToolSet::ReadOnly | ToolSet::ReadOnlyVision) {
        tools.retain(|tool| {
            matches!(
                tool["function"]["name"].as_str(),
                Some("glob" | "grep" | "read_file" | "read_output")
            )
        });
    }
    if matches!(set, ToolSet::FullVision | ToolSet::ReadOnlyVision)
        && let Some(read) = tools
            .iter_mut()
            .find(|tool| tool["function"]["name"] == "read_file")
    {
        let description = read["function"]["description"].as_str().unwrap_or_default();
        read["function"]["description"] = json!(format!(
            "{description} 也可查看项目内图片，传入 path 即可。"
        ));
    }
    json!(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(delta: Value) -> Value {
        json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]})
    }

    #[test]
    fn preserves_interleaving_and_call_identity() -> anyhow::Result<()> {
        let mut value = Accumulator::default();
        value.push_chunk(chunk(json!({"reasoning_content":"先读"})))?;
        value.push_chunk(chunk(json!({"tool_calls":[{"index":0,"id":"a",
            "function":{"name":"read_file","arguments":"{\"path\":"}}]})))?;
        value.push_chunk(chunk(json!({"reasoning_content":"再检查"})))?;
        value.push_chunk(chunk(json!({"tool_calls":[{"id":"a",
            "function":{"arguments":"\"a.rs\"}"}}]})))?;
        value.push_chunk(chunk(json!({"content":"完成"})))?;
        assert_eq!(value.generation.blocks.len(), 4);
        assert!(matches!(&value.generation.blocks[1].content,
            BlockContent::Tool { arguments, .. } if arguments == "{\"path\":\"a.rs\"}"));
        value.generation.finish_reason = Some("length".into());
        assert!(value.generation.finish_generation().is_err());
        Ok(())
    }

    #[test]
    fn stream_wait_budget_separates_first_token_and_idle_timeouts() {
        // 未收到首 token 时，受 300s 限制
        assert_eq!(
            stream_wait_budget(false, Duration::from_secs(299), Duration::from_secs(0)),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            stream_wait_budget(false, Duration::from_secs(300), Duration::from_secs(0)),
            None
        );

        // 已收到首 token 后，即使 attempt_elapsed = 600s（超过 300s），只要 idle_elapsed = 10s，仍返回 Some(110s)
        assert_eq!(
            stream_wait_budget(true, Duration::from_secs(600), Duration::from_secs(10)),
            Some(Duration::from_secs(110))
        );

        // 已收到首 token 后，若 idle_elapsed = 120s，返回 None
        assert_eq!(
            stream_wait_budget(true, Duration::from_secs(600), Duration::from_secs(120)),
            None
        );

        // ProviderFailure::from_error 对两种超时都返回 Timeout
        assert_eq!(
            ProviderFailure::from_error(&timeout_error(false)),
            Some(ProviderFailure::Timeout)
        );
        assert_eq!(
            ProviderFailure::from_error(&timeout_error(true)),
            Some(ProviderFailure::Timeout)
        );
    }

    #[test]
    fn rejects_conflicting_call_ids() -> anyhow::Result<()> {
        let mut value = Accumulator::default();
        value.push_chunk(chunk(json!({"tool_calls":[{"index":0,"id":"a"}]})))?;
        assert!(
            value
                .push_chunk(chunk(json!({"tool_calls":[{"index":0,"id":"b"}]})))
                .is_err()
        );
        assert!(
            value
                .push_chunk(chunk(json!({"tool_calls":[{"index":1,"id":"a"}]})))
                .is_err()
        );
        Ok(())
    }
}
