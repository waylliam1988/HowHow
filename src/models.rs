//! Local model identity, advertised controls, and finite request compilation.
use crate::errors::ErrorCode;
use crate::provider::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reasoning {
    #[default]
    Default,
    Off,
    On,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    #[default]
    Kobold,
    KoboldQwen,
    ChatTemplate,
    OpenAi,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    #[default]
    Unknown,
    Toggle {
        template_hash: String,
        #[serde(default)]
        control: Control,
    },
    Levels {
        levels: Vec<Reasoning>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        parameters: BTreeMap<Reasoning, String>,
        template_hash: String,
        #[serde(default)]
        control: Control,
    },
}

impl Capability {
    pub fn accepts(&self, choice: Reasoning) -> bool {
        choice == Reasoning::Default
            || match self {
                Self::Unknown => false,
                Self::Toggle { .. } => matches!(choice, Reasoning::Off | Reasoning::On),
                Self::Levels { levels, .. } => levels.contains(&choice),
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub model: String,
    #[serde(default)]
    pub reasoning: Reasoning,
}

#[derive(Clone, Debug, Serialize)]
pub struct Descriptor {
    pub id: String,
    pub name: String,
    pub capability: Capability,
    pub context_capacity: Option<usize>,
    pub vision: Option<bool>,
    pub output_limit: Option<usize>,
    #[serde(skip)]
    pub service_version: Option<String>,
}

pub fn short_name(id: &str) -> String {
    static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^([A-Za-z][\w.]*?)[-_](\d+(?:\.\d+)?[Bb])(?:[-_]|$)")
            .expect("constant model-name pattern")
    });
    let leaf = id.rsplit(['/', '\\']).next().unwrap_or(id);
    PATTERN.captures(leaf).map_or_else(
        || leaf.strip_suffix(".gguf").unwrap_or(leaf).to_owned(),
        |groups| format!("{} {}", &groups[1], groups[2].to_uppercase()),
    )
}

pub fn from_metadata(id: &str, version: &Value, props: &Value) -> Capability {
    if version["result"] != "KoboldCpp" || version["jinja"] != true || props["model_path"] != id {
        return Capability::Unknown;
    }
    let Some(template) = props["chat_template"]
        .as_str()
        .filter(|text| text.contains("enable_thinking"))
    else {
        return Capability::Unknown;
    };
    let template_hash = format!("{:x}", Sha256::digest(template.as_bytes()));
    // This template declares a native finite effort set. Do not send Kobold's generic
    // "high"/"minimal" labels into a template that only accepts xhigh/medium/low.
    if template.contains("Supported types are xhigh")
        && template.contains("'medium'")
        && template.contains("'low'")
    {
        return Capability::Levels {
            levels: vec![
                Reasoning::Off,
                Reasoning::Low,
                Reasoning::Medium,
                Reasoning::High,
            ],
            template_hash,
            control: Control::KoboldQwen,
            parameters: BTreeMap::new(),
        };
    }
    // Budget semantics are verified against these releases, never inferred from the model name.
    let version = version["version"].as_str().unwrap_or("");
    let parts: Vec<u32> = version
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if parts.len() == 3 && parts.as_slice() >= [1, 112, 2].as_slice() && parts[0] == 1 {
        Capability::Levels {
            levels: vec![
                Reasoning::Off,
                Reasoning::Minimal,
                Reasoning::Low,
                Reasoning::Medium,
                Reasoning::High,
            ],
            template_hash,
            control: Control::Kobold,
            parameters: BTreeMap::new(),
        }
    } else {
        Capability::Toggle {
            template_hash,
            control: Control::Kobold,
        }
    }
}

fn vision_capability(
    row: &Value,
    version: &Value,
    props: &Value,
    single_model: bool,
) -> Option<bool> {
    let projector = version["vision"].as_bool();
    let runtime = props["modalities"]["vision"].as_bool();
    if version["result"] == "KoboldCpp" {
        // These flags describe the actual loaded projector, including a disabled one.
        return match (projector, runtime) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            _ => projector.or(runtime),
        };
    }
    (if single_model { runtime } else { None }).or_else(|| {
        row["architecture"]["input_modalities"]
            .as_array()
            .filter(|modalities| !modalities.is_empty() && modalities.iter().all(Value::is_string))
            .map(|modalities| modalities.iter().any(|value| value == "image"))
    })
}

pub async fn inspect(
    client: &reqwest::Client,
    connection: &Connection,
) -> anyhow::Result<Vec<Descriptor>> {
    let value: Value = connection
        .authorize(client.get(connection.endpoint("models")))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut version = Value::Null;
    let mut props = Value::Null;
    let mut capacity = None;
    let mut running_models = Value::Null;
    let mut studio_models = Value::Null;
    let url = reqwest::Url::parse(&connection.base_url)?;
    if url.path().trim_end_matches('/') == "/v1" {
        let root = connection
            .base_url
            .trim_end_matches('/')
            .trim_end_matches("/v1");
        version = metadata(client, &format!("{root}/api/extra/version")).await;
        props = metadata(client, &format!("{root}/props")).await;
        if version["result"] == "KoboldCpp" {
            capacity = metadata(client, &format!("{root}/api/extra/true_max_context_length")).await
                ["value"]
                .as_u64()
                .map(|n| n as usize);
        }
        // Ollama exposes the running context separately from training capacity.
        if capacity.is_none() && props.is_null() {
            running_models = metadata(client, &format!("{root}/api/ps")).await;
        }
        if url.port() == Some(1234) {
            studio_models = metadata(client, &format!("{root}/api/v1/models")).await;
        }
    }
    let rows = value["data"].as_array().cloned().unwrap_or_default();
    Ok(rows
        .iter()
        .filter_map(|row| row["id"].as_str().map(|id| (row, id)))
        .map(|(row, id)| {
            let mut capability = from_metadata(id, &version, &props);
            if matches!(capability, Capability::Unknown) {
                if let Some(levels) = row["supported_reasoning_efforts"]
                    .as_array()
                    .or_else(|| row["reasoning"]["efforts"].as_array())
                {
                    let levels: Vec<Reasoning> = levels
                        .iter()
                        .filter_map(|value| {
                            let name = value.as_str().or_else(|| value["id"].as_str())?;
                            if name == "none" {
                                Some(Reasoning::Off)
                            } else {
                                serde_json::from_value(json!(name)).ok()
                            }
                        })
                        .filter(|level| *level != Reasoning::Default)
                        .collect();
                    if !levels.is_empty() {
                        capability = Capability::Levels {
                            levels,
                            template_hash: String::new(),
                            control: Control::OpenAi,
                            parameters: BTreeMap::new(),
                        };
                    }
                } else if rows.len() == 1
                    && props["chat_template"]
                        .as_str()
                        .is_some_and(|template| template.contains("enable_thinking"))
                    && version["result"] != "KoboldCpp"
                {
                    capability = Capability::Toggle {
                        template_hash: format!(
                            "{:x}",
                            Sha256::digest(props["chat_template"].as_str().unwrap_or_default())
                        ),
                        control: Control::ChatTemplate,
                    };
                }
            }
            let running = running_models["models"].as_array().and_then(|models| {
                models
                    .iter()
                    .find(|model| model["name"] == id || model["model"] == id)
            });
            let studio = studio_models["models"].as_array().and_then(|models| {
                models
                    .iter()
                    .find(|model| model["key"] == id || model["id"] == id)
            });
            let context_capacity = capacity
                .or_else(|| {
                    props["default_generation_settings"]["n_ctx"]
                        .as_u64()
                        .map(|n| n as usize)
                })
                .or_else(|| {
                    row["max_model_len"]
                        .as_u64()
                        .or_else(|| row["context_length"].as_u64())
                        .map(|n| n as usize)
                })
                .or_else(|| {
                    running
                        .and_then(|model| model["context_length"].as_u64())
                        .map(|n| n as usize)
                })
                .or_else(|| {
                    studio
                        .and_then(|model| model["loaded_instances"].as_array())
                        .and_then(|instances| instances.first())
                        .and_then(|instance| instance["config"]["context_length"].as_u64())
                        .map(|n| n as usize)
                })
                .filter(|n| (2048..=2_097_152).contains(n));
            Descriptor {
                id: id.into(),
                name: short_name(id),
                capability,
                context_capacity,
                vision: vision_capability(row, &version, &props, rows.len() == 1),
                output_limit: row["max_output_tokens"]
                    .as_u64()
                    .or_else(|| studio.and_then(|model| model["max_output_tokens"].as_u64()))
                    .and_then(|limit| usize::try_from(limit).ok())
                    .filter(|limit| *limit > 0),
                service_version: (version["result"] == "KoboldCpp").then(|| {
                    format!(
                        "KoboldCpp {}",
                        version["version"].as_str().unwrap_or("unknown")
                    )
                }),
            }
        })
        .collect())
}

async fn metadata(client: &reqwest::Client, url: &str) -> Value {
    let Ok(mut response) = client
        .get(url)
        .timeout(std::time::Duration::from_millis(800))
        .send()
        .await
    else {
        return Value::Null;
    };
    if !response.status().is_success() {
        return Value::Null;
    }
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len() + chunk.len() > 262_144 {
            return Value::Null;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

pub async fn discover(
    client: &reqwest::Client,
    base_url: &str,
    credential: Option<String>,
    protocol: crate::provider::Protocol,
) -> anyhow::Result<(String, Vec<Descriptor>)> {
    let make = |url: String| Connection {
        base_url: url,
        model: "discovery".into(),
        protocol,
        ..Connection::default()
    };
    if !base_url.trim().is_empty() {
        let mut connection = make(base_url.trim().into());
        connection.api_key = credential;
        connection.validate()?;
        return Ok((
            connection.base_url.clone(),
            inspect(client, &connection).await?,
        ));
    }
    let urls = [
        "http://127.0.0.1:1234/v1",
        "http://127.0.0.1:11434/v1",
        "http://127.0.0.1:5001/v1",
        "http://127.0.0.1:8080/v1",
    ];
    let results = futures_util::future::join_all(urls.iter().map(|url| async {
        let connection = make((*url).into());
        inspect(client, &connection).await
    }))
    .await;
    for (url, result) in urls.into_iter().zip(results) {
        if let Ok(models) = result
            && !models.is_empty()
        {
            return Ok((url.into(), models));
        }
    }
    Err(crate::errors::error(
        ErrorCode::NoLocalModel,
        "未找到本地模型服务，请启动服务或输入实际地址。",
    ))
}

pub fn apply(body: &mut Value, connection: &Connection) {
    let control = match connection.reasoning_capability {
        Capability::Toggle { control, .. } | Capability::Levels { control, .. } => control,
        Capability::Unknown => Control::Kobold,
    };
    if control == Control::ChatTemplate {
        if connection.reasoning != Reasoning::Default {
            body["chat_template_kwargs"] =
                json!({"enable_thinking":connection.reasoning!=Reasoning::Off});
        }
        return;
    }
    if control == Control::OpenAi {
        let effort = match connection.reasoning {
            Reasoning::Default => return,
            Reasoning::Off => "none",
            Reasoning::On | Reasoning::High => "high",
            Reasoning::Minimal => "minimal",
            Reasoning::Low => "low",
            Reasoning::Medium => "medium",
            Reasoning::Xhigh => "xhigh",
            Reasoning::Max => "max",
        };
        let effort = match &connection.reasoning_capability {
            Capability::Levels { parameters, .. } if connection.reasoning != Reasoning::Off => {
                parameters
                    .get(&connection.reasoning)
                    .map_or(effort, String::as_str)
            }
            _ => effort,
        };
        body["reasoning_effort"] = json!(effort);
        return;
    }

    match connection.reasoning {
        Reasoning::Default => {}
        Reasoning::Off => {
            body["chat_template_kwargs"] = json!({"enable_thinking":false});
            body["reasoning_effort"] = json!("none");
        }
        choice => {
            body["chat_template_kwargs"] = json!({"enable_thinking":true});
            body["reasoning_effort"] = json!(match choice {
                Reasoning::Minimal => "minimal",
                Reasoning::Low => "low",
                Reasoning::Medium => "medium",
                Reasoning::Xhigh => "xhigh",
                Reasoning::Max => "max",
                _ if control == Control::KoboldQwen => "xhigh",
                _ => "high",
            });
            // High has no server-side phase cap. Reserve a quarter for an answer or tool call.
            if matches!(
                choice,
                Reasoning::High | Reasoning::Xhigh | Reasoning::Max | Reasoning::On
            ) {
                body["thinking_budget_tokens"] = json!(
                    connection
                        .max_output_tokens
                        .saturating_sub((connection.max_output_tokens / 4).max(16))
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_metadata_distinguishes_disabled_from_unknown() {
        let props = json!({"modalities":{"vision":true}});
        assert_eq!(
            vision_capability(
                &Value::Null,
                &json!({"result":"KoboldCpp","vision":true}),
                &props,
                true
            ),
            Some(true)
        );
        assert_eq!(
            vision_capability(
                &Value::Null,
                &json!({"result":"KoboldCpp","vision":false}),
                &props,
                true
            ),
            Some(false)
        );
        assert_eq!(
            vision_capability(&Value::Null, &Value::Null, &Value::Null, true),
            None
        );
        assert_eq!(
            vision_capability(
                &json!({"architecture":{"input_modalities":["text","image"]}}),
                &Value::Null,
                &Value::Null,
                false
            ),
            Some(true)
        );
    }
    #[test]
    fn qwen_native_template_maps_high_to_xhigh_and_rejects_minimal() {
        let capability = from_metadata(
            "model",
            &json!({"result":"KoboldCpp","version":"1.117.1","jinja":true}),
            &json!({"model_path":"model","chat_template":"enable_thinking; ('xhigh', 'medium', 'low'); Supported types are xhigh"}),
        );
        assert!(!capability.accepts(Reasoning::Minimal));
        assert!(capability.accepts(Reasoning::High));
        let mut connection = Connection {
            api_key: None,
            base_url: "http://localhost:1/v1".into(),
            model: "model".into(),
            context_capacity: 16384,
            max_output_tokens: 4096,
            context_capacity_detected: false,
            model_output_limit: None,
            service_version: None,
            vision: None,
            reasoning: Reasoning::High,
            protocol: Default::default(),
            retry: Default::default(),
            reasoning_capability: capability,
        };
        let request = crate::provider::request(&connection, vec![], crate::provider::ToolSet::Full);
        assert_eq!(request["reasoning_effort"], "xhigh");
        assert_eq!(request["thinking_budget_tokens"], 3072);
        connection.reasoning = Reasoning::Medium;
        assert_eq!(
            crate::provider::request(&connection, vec![], crate::provider::ToolSet::Full)["reasoning_effort"],
            "medium"
        );
        connection.reasoning = Reasoning::Off;
        assert_eq!(
            crate::provider::request(&connection, vec![], crate::provider::ToolSet::Full)["chat_template_kwargs"]
                ["enable_thinking"],
            false
        );
    }
    #[test]
    fn identity_and_capabilities_are_not_guessed() {
        let id = "koboldcpp/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M";
        assert_eq!(short_name(id), "Gemma4 12B");
        assert_eq!(short_name("local/Unknown"), "Unknown");
        let version = json!({"result":"KoboldCpp","version":"1.117.1","jinja":true});
        let props = json!({"model_path":id,"chat_template":"{{ enable_thinking }}"});
        assert!(from_metadata(id, &version, &props).accepts(Reasoning::Medium));
        assert!(!from_metadata("different", &version, &props).accepts(Reasoning::Off));
        assert!(!from_metadata(id, &Value::Null, &props).accepts(Reasoning::High));
    }

    #[test]
    fn compatible_kobold_upgrade_does_not_drop_advertised_levels() {
        let version = json!({"result":"KoboldCpp","version":"1.118.0","jinja":true});
        let capability = from_metadata(
            "model",
            &version,
            &json!({"model_path":"model","chat_template":"{{enable_thinking}}"}),
        );
        assert!(capability.accepts(Reasoning::Medium));
    }

    #[test]
    fn compilation_keeps_identity_and_total_budget_and_default_omits_controls() {
        let mut connection = Connection {
            api_key: None,
            base_url: "http://localhost:1/v1".into(),
            model: "raw/model".into(),
            context_capacity: 16384,
            max_output_tokens: 2048,
            context_capacity_detected: false,
            model_output_limit: None,
            service_version: None,
            vision: None,
            reasoning: Reasoning::Default,
            protocol: Default::default(),
            retry: Default::default(),
            reasoning_capability: Capability::Unknown,
        };
        let request = crate::provider::request(&connection, vec![], crate::provider::ToolSet::None);
        assert!(request.get("reasoning_effort").is_none());
        connection.reasoning = Reasoning::High;
        let request = crate::provider::request(&connection, vec![], crate::provider::ToolSet::None);
        assert_eq!(request["thinking_budget_tokens"], 1536);
        assert_eq!(request["max_tokens"], 2048);
        assert_eq!(request["model"], "raw/model");
        connection.reasoning = Reasoning::Off;
        let request = crate::provider::request(&connection, vec![], crate::provider::ToolSet::None);
        assert_eq!(request["reasoning_effort"], "none");
        assert_eq!(request["chat_template_kwargs"]["enable_thinking"], false);
    }
}
