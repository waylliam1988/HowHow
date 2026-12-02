use super::{PermissionPreset, Settings};
use crate::errors::ErrorCode;
use crate::{application::Application, http::ApiResult, provider, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/settings", get(settings_get).put(settings_put))
        .route(
            "/api/sessions/{id}/profile",
            get(session_connection).put(select_profile),
        )
        .route("/api/sessions/{id}/permission", put(set_permission))
}
pub(crate) fn environment_credential(name: &str) -> anyhow::Result<Option<String>> {
    crate::errors::require(
        !name.is_empty()
            && name.len() <= 128
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
        ErrorCode::InvalidCredential,
        "环境变量名仅可包含英文字母、数字和下划线。",
    )?;
    let value = std::env::var(name).ok().filter(|value| !value.is_empty());
    crate::errors::require(
        value.as_ref().is_none_or(|value| {
            value.len() <= 4096 && value.bytes().all(|byte| byte.is_ascii_graphic())
        }),
        ErrorCode::InvalidCredential,
        "环境变量中的密钥格式无效。",
    )?;
    Ok(value)
}
pub async fn settings(app: &Application) -> anyhow::Result<Settings> {
    Ok(app
        .store
        .preference("experience")
        .await?
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default())
}
async fn settings_get(State(app): State<Arc<Application>>) -> ApiResult {
    Ok(Json(settings_view(&settings(&app).await?)))
}

fn settings_view(settings: &Settings) -> Value {
    let mut view = json!(settings);
    for profile in view["profiles"].as_array_mut().into_iter().flatten() {
        let has_credential = profile
            .as_object_mut()
            .and_then(|profile| profile.remove("credential"))
            .is_some();
        profile["has_credential"] = json!(has_credential);
    }
    view
}
async fn settings_put(
    State(app): State<Arc<Application>>,
    Json(mut value): Json<Settings>,
) -> ApiResult {
    crate::errors::require(
        value.profiles.len() <= 64,
        ErrorCode::InvalidProfiles,
        "最多保存 64 个连接",
    )?;
    let mut ids = std::collections::HashSet::new();
    let previous = settings(&app).await?;
    for profile in &mut value.profiles {
        uuid::Uuid::parse_str(&profile.id)?;
        crate::errors::require(
            ids.insert(&profile.id) && !profile.name.trim().is_empty() && profile.name.len() <= 160,
            ErrorCode::InvalidProfile,
            "连接名称为空或 ID 重复",
        )?;
        profile.connection.validate()?;
        if let Some(name) = &profile.credential_env {
            environment_credential(name)?;
        }
        crate::errors::require(
            profile
                .provider_name
                .as_ref()
                .is_none_or(|name| !name.trim().is_empty() && name.chars().count() <= 100),
            ErrorCode::InvalidProfile,
            "供应商名称须为 1 至 100 个字符。",
        )?;
        let source = profile.credential_source.take();
        profile.credential = match profile.credential.take() {
            Some(key) if key.is_empty() => None,
            Some(key) => {
                crate::errors::require(
                    key.len() <= 4096 && key.bytes().all(|byte| byte.is_ascii_graphic()),
                    ErrorCode::InvalidCredential,
                    "API 密钥格式无效",
                )?;
                Some(key)
            }
            None => previous
                .profiles
                .iter()
                .find(|existing| {
                    (existing.id == profile.id || source.as_ref() == Some(&existing.id))
                        && existing.connection.base_url == profile.connection.base_url
                })
                .and_then(|existing| existing.credential.clone()),
        };
        if let Some(crate::models::Capability::Levels {
            levels,
            parameters,
            control,
            ..
        }) = &profile.capability
        {
            crate::errors::require(
                !levels.is_empty()
                    && levels.len() <= 8
                    && levels
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == levels.len()
                    && !levels.contains(&crate::models::Reasoning::Default)
                    && (parameters.is_empty() || *control == crate::models::Control::OpenAi)
                    && parameters.iter().all(|(level, value)| {
                        levels.contains(level) && !value.trim().is_empty() && value.len() <= 128
                    }),
                ErrorCode::InvalidCapability,
                "请选择有效的模型思考档位",
            )?;
        }
    }
    app.store
        .save_preference("experience", &serde_json::to_string(&value)?)
        .await?;
    Ok(Json(settings_view(&value)))
}

#[derive(Deserialize)]
struct ProfileChoice {
    id: Option<String>,
}
async fn select_profile(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(choice): Json<ProfileChoice>,
) -> ApiResult {
    let config = settings(&app).await?;
    let selected = choice
        .id
        .as_ref()
        .map(|id| {
            config
                .profiles
                .iter()
                .find(|profile| &profile.id == id)
                .ok_or_else(|| crate::errors::error(ErrorCode::ProfileNotFound, "模型连接已移除"))
        })
        .transpose()?;
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    next.experience.profile_id = choice.id;
    next.model_selection = selected.map(|profile| crate::models::Selection {
        model: profile.connection.model.clone(),
        reasoning: profile.connection.reasoning,
    });
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(crate::http::session_view(&owner)))
}

async fn set_permission(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(policy): Json<PermissionPreset>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    if policy == PermissionPreset::ReadOnly {
        for command in &mut next.commands {
            if matches!(
                command.state,
                crate::approval::CommandState::AwaitingApproval
                    | crate::approval::CommandState::Launching
            ) {
                command.state = crate::approval::CommandState::Finished {
                    outcome: crate::approval::CommandOutcome::Denied,
                };
            }
        }
    }
    next.experience.permission = Some(policy);
    app.publish(&handle, &next).await?;
    *owner = next;
    handle.command_decisions.notify_waiters();
    Ok(Json(crate::http::session_view(&owner)))
}
pub async fn connection(
    app: &Application,
    owner: &session::Session,
) -> anyhow::Result<(provider::Connection, Option<crate::models::Capability>)> {
    if let Some(id) = &owner.experience.profile_id {
        let profile = settings(app)
            .await?
            .profiles
            .into_iter()
            .find(|profile| &profile.id == id)
            .ok_or_else(|| {
                crate::errors::error(ErrorCode::ProfileNotFound, "模型连接已移除，请重新选择")
            })?;
        let mut connection = profile.connection;
        connection.api_key = match (profile.credential, profile.credential_env) {
            (None, Some(name)) => environment_credential(&name)?,
            (key, _) => key,
        };
        Ok((connection, profile.capability))
    } else {
        Ok((
            app.connection
                .read()
                .await
                .clone()
                .ok_or_else(|| crate::errors::error(ErrorCode::NoConnection, "请先连接本地模型"))?,
            None,
        ))
    }
}
pub async fn capture(
    app: &Application,
    mut connection: provider::Connection,
    capability: Option<crate::models::Capability>,
) -> anyhow::Result<provider::Connection> {
    let reasoning = connection.reasoning;
    if capability.is_some() {
        connection.reasoning = crate::models::Reasoning::Default;
    }
    let mut connection = provider::capture_connection(&app.client, connection).await?;
    if let Some(capability) = capability {
        crate::errors::require(
            capability.accepts(reasoning),
            ErrorCode::UnsupportedReasoning,
            "此连接没有启用这个思考档位",
        )?;
        connection.reasoning = reasoning;
        connection.reasoning_capability = capability;
        connection.update_output_budget();
    }
    Ok(connection)
}
async fn session_connection(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
) -> ApiResult {
    let owner = app.session(&id).await?.owner.lock().await.clone();
    let (mut connection, capability) = connection(&app, &owner).await?;
    if let Some(capability) = &capability {
        connection.reasoning_capability = capability.clone();
    }
    Ok(Json(
        json!({"model_name": crate::models::short_name(&connection.model), "connection": connection, "capability_override": capability}),
    ))
}
