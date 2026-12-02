use crate::errors::ErrorCode;
use crate::{application::Application, errors, http::ApiResult, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::put,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use tokio_util::sync::CancellationToken;

pub const TOOL_NAME: &str = "ask_user_question";

const MAX_QUESTIONS: usize = 16;
const MAX_OPTIONS: usize = 16;
const MAX_OPTION_BYTES: usize = 1024;
const MAX_QUESTION_BYTES: usize = 8192;
const MAX_CUSTOM_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionState {
    Pending,
    Answered { answers: Vec<Answer> },
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub run_id: session::RunId,
    pub block_id: session::BlockId,
    pub questions: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_ms: Option<u64>,
    pub state: QuestionState,
}

pub fn decode(arguments: &str) -> anyhow::Result<Vec<Item>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Arguments {
        questions: Vec<Item>,
    }

    serde_json::from_str::<Arguments>(arguments)
        .map(|arguments| arguments.questions)
        .map_err(|error| crate::errors::error(ErrorCode::InvalidArguments, format!("{error}")))
}

pub fn schema() -> Value {
    json!({"type":"function","function":{
        "name":TOOL_NAME,
        "description":"等待用户处理所提问题。可一次问多个独立的问题。有推荐方案时放在首位并简述理由。",
        "parameters":{"type":"object","required":["questions"],"additionalProperties":false,
            "properties":{"questions":{"type":"array","minItems":1,"maxItems":MAX_QUESTIONS,"items":{
                "type":"object","required":["question"],"additionalProperties":false,
                "properties":{
                    "question":{"type":"string","minLength":1},
                    "options":{"type":"array","maxItems":MAX_OPTIONS,"uniqueItems":true,
                        "items":{"type":"string","minLength":1},"description":"简短的选项；省略时可自由作答"},
                    "multi_select":{"type":"boolean","default":false}
                }
            }}}
        }
    }})
}

fn validate_prompt(items: &[Item]) -> anyhow::Result<()> {
    crate::errors::require(
        (1..=MAX_QUESTIONS).contains(&items.len())
            && items.iter().all(|item| {
                let mut options = HashSet::new();
                !item.question.trim().is_empty()
                    && item.question.len() <= MAX_QUESTION_BYTES
                    && item.options.len() <= MAX_OPTIONS
                    && item.options.iter().all(|option| {
                        !option.trim().is_empty()
                            && option.len() <= MAX_OPTION_BYTES
                            && options.insert(option.trim())
                    })
            }),
        ErrorCode::InvalidQuestion,
        "问题或选项无效",
    )
}

pub async fn ask(
    app: &Application,
    handle: &session::SessionHandle,
    run_id: &session::RunId,
    block_id: &session::BlockId,
    questions: Vec<Item>,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    validate_prompt(&questions)?;
    let id = uuid::Uuid::new_v4().to_string();
    {
        let mut owner = handle.owner.lock().await;
        crate::errors::require(
            !cancel.is_cancelled(),
            ErrorCode::Cancelled,
            "用户已停止，未取得回答",
        )?;
        let mut next = owner.clone();
        next.experience.questions.push(Question {
            id: id.clone(),
            run_id: run_id.clone(),
            block_id: block_id.clone(),
            questions,
            answered_ms: None,
            state: QuestionState::Pending,
        });
        app.publish(handle, &next).await?;
        *owner = next;
    }
    loop {
        let notified = handle.interaction.notified();
        {
            let owner = handle.owner.lock().await;
            crate::errors::require(
                !cancel.is_cancelled(),
                ErrorCode::Cancelled,
                "用户已停止，未取得回答",
            )?;
            let item = find_question(&owner, &id)?;
            match &item.state {
                QuestionState::Answered { answers } => {
                    let answers: Vec<_> = item
                        .questions
                        .iter()
                        .zip(answers)
                        .map(|(question, answer)| {
                            let mut result = json!(answer);
                            result["question"] = json!(question.question);
                            if answer.selected.is_empty() && answer.custom.is_none() {
                                result["skipped"] = json!(true);
                            }
                            result
                        })
                        .collect();
                    return Ok(json!({"answers": answers}));
                }
                QuestionState::Cancelled => {
                    return Err(crate::errors::error(
                        ErrorCode::Cancelled,
                        "用户已停止，未取得回答",
                    ));
                }
                QuestionState::Pending => {}
            }
        }
        tokio::select! {
            _ = notified => {}
            _ = cancel.cancelled() => return Err(crate::errors::error(ErrorCode::Cancelled, "用户已停止，未取得回答")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    answers: Vec<Answer>,
}

fn response(items: &[Item], mut answers: Vec<Answer>) -> anyhow::Result<Vec<Answer>> {
    crate::errors::require(
        items.len() == answers.len(),
        ErrorCode::InvalidQuestion,
        "请按顺序提交每道题的答案",
    )?;
    for (item, answer) in items.iter().zip(&mut answers) {
        answer.custom = answer.custom.take().and_then(|text| {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        });
        let selected: HashSet<_> = answer.selected.iter().collect();
        crate::errors::require(
            answer
                .custom
                .as_ref()
                .is_none_or(|text| text.len() <= MAX_CUSTOM_BYTES)
                && selected.len() == answer.selected.len()
                && selected.iter().all(|label| item.options.contains(label))
                && (item.multi_select
                    || selected.len() + usize::from(answer.custom.is_some()) <= 1),
            ErrorCode::InvalidQuestion,
            "答案与选项不匹配或自定义答案太长",
        )?;
        answer.selected = item
            .options
            .iter()
            .filter(|label| selected.contains(label))
            .cloned()
            .collect();
    }
    Ok(answers)
}

pub fn routes() -> Router<Arc<Application>> {
    Router::new().route("/api/sessions/{id}/questions/{question}", put(answer))
}

fn find_question<'a>(owner: &'a session::Session, id: &str) -> anyhow::Result<&'a Question> {
    owner
        .experience
        .questions
        .iter()
        .find(|item| item.id == id)
        .ok_or_else(|| errors::error(ErrorCode::QuestionNotFound, "问题不存在"))
}

async fn answer(
    State(app): State<Arc<Application>>,
    Path((id, question)): Path<(String, String)>,
    Json(request): Json<Submission>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let item = find_question(&owner, &question)?;
    crate::errors::require(
        item.state != QuestionState::Cancelled,
        ErrorCode::QuestionClosed,
        "问题已结束",
    )?;
    let answers = response(&item.questions, request.answers)?;
    if let QuestionState::Answered { answers: previous } = &item.state {
        crate::errors::require(
            *previous == answers,
            ErrorCode::AlreadyAnswered,
            "此问题已经处理",
        )?;
        return Ok(Json(crate::http::session_view(&owner)));
    }
    crate::errors::require(
        owner.active_run().is_some_and(|run| {
            run.id == item.run_id && !matches!(run.state, session::RunState::Stopping)
        }),
        ErrorCode::QuestionClosed,
        "问题已结束",
    )?;
    let mut next = owner.clone();
    let item = next
        .experience
        .questions
        .iter_mut()
        .find(|item| item.id == question)
        .expect("question in cloned session");
    item.state = QuestionState::Answered { answers };
    item.answered_ms = Some(session::now_millis());
    app.publish(&handle, &next).await?;
    *owner = next;
    handle.interaction.notify_waiters();
    Ok(Json(crate::http::session_view(&owner)))
}
