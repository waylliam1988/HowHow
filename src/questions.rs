//! User question batches, foreground waiting and delivery of late replies.
use crate::{application::Application, errors, http::ApiResult, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    response::sse::{Event, KeepAlive, Sse},
    routing::put,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_TIMEOUT: i64 = 120;
const MAX_TIMEOUT: i64 = 2_147_483;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub options: Vec<Choice>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Choice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Response {
    pub id: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionState {
    Pending,
    Answered {
        answer: String,
    },
    Skipped,
    Cancelled,
    Continued,
    BatchAnswered {
        answers: Vec<Response>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<session::MessageId>,
    },
    ReplyQueued {
        answers: Vec<Response>,
        message_id: session::MessageId,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Wait {
    Running {
        deadline_ms: u64,
    },
    Paused {
        remaining_ms: u64,
        lease_until_ms: u64,
        client: String,
    },
    Held,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub run_id: session::RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<session::BlockId>,
    // Older sessions and callers retain their original single-question shape.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<Wait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_ms: Option<u64>,
    pub state: QuestionState,
}

pub struct Prompt {
    pub question: String,
    pub options: Vec<String>,
    pub questions: Vec<Item>,
    pub timeout: Option<i64>,
}

pub fn schema() -> (&'static str, Value, Value) {
    (
        "一次向用户提出一项或多项问题。推荐项放在首位，标签以 (Recommended) 结尾。跳过表示用户未给出决定。计时结束返回 pending，此时可继续与回答无关的工作，用户仍可补答；必须先得到答案时传 timeout:-1。",
        json!({
            "questions": {"type":"array","minItems":1,"maxItems":16,"items":{
                "type":"object","required":["id","question"],"additionalProperties":false,
                "properties":{
                    "id":{"type":"string"},"question":{"type":"string"},"header":{"type":"string"},
                    "detail":{"type":"string","description":"可选 Markdown 说明"},
                    "multi_select":{"type":"boolean"},
                    "options":{"type":"array","items":{"type":"object","required":["label"],"additionalProperties":false,
                        "properties":{"label":{"type":"string"},"description":{"type":"string"}}}}
                }
            }},
            "timeout": {"type":"integer","anyOf":[{"const":-1},{"minimum":1,"maximum":MAX_TIMEOUT}],"default":DEFAULT_TIMEOUT,
                "description":"整批等待秒数。默认 120 秒；-1 表示一直等待。"}
        }),
        json!(["questions"]),
    )
}

fn validate_prompt(prompt: &Prompt) -> anyhow::Result<()> {
    let mut ids = HashSet::new();
    let valid_items = prompt.questions.iter().all(|item| {
        let mut labels = HashSet::new();
        !item.id.trim().is_empty()
            && item.id.len() <= 128
            && ids.insert(&item.id)
            && !item.question.trim().is_empty()
            && item.question.len() <= 8192
            && item
                .header
                .as_ref()
                .is_none_or(|header| header.len() <= 1024)
            && item
                .detail
                .as_ref()
                .is_none_or(|detail| detail.len() <= 32 * 1024)
            && item.options.len() <= 16
            && item.options.iter().all(|choice| {
                !choice.label.trim().is_empty()
                    && choice.label.len() <= 1024
                    && labels.insert(&choice.label)
                    && choice
                        .description
                        .as_ref()
                        .is_none_or(|text| text.len() <= 4096)
            })
    });
    errors::require(
        if prompt.questions.is_empty() {
            prompt.timeout.is_none()
                && !prompt.question.trim().is_empty()
                && prompt.question.len() <= 8192
                && prompt.options.len() <= 16
                && prompt.options.iter().all(|option| option.len() <= 1024)
        } else {
            prompt.questions.len() <= 16 && valid_items
        },
        "InvalidQuestion: 问题、选项或问题 ID 无效",
    )?;
    errors::require(
        prompt
            .timeout
            .is_none_or(|timeout| timeout == -1 || (1..=MAX_TIMEOUT).contains(&timeout)),
        "InvalidQuestion: 等待时间必须是 -1 或有效的正整数秒数",
    )
}

pub async fn ask(
    app: &Application,
    handle: &session::SessionHandle,
    run_id: &session::RunId,
    block_id: &session::BlockId,
    call_id: &str,
    prompt: Prompt,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    validate_prompt(&prompt)?;
    let id = uuid::Uuid::new_v4().to_string();
    let wait = prompt
        .timeout
        .filter(|timeout| *timeout > 0)
        .map(|timeout| Wait::Running {
            deadline_ms: session::now_millis() + timeout as u64 * 1000,
        });
    {
        let mut owner = handle.owner.lock().await;
        if !prompt.questions.is_empty() {
            errors::require(
                owner.experience.parent_task.is_none(),
                "InvalidQuestion: 请在主会话中提问",
            )?;
        }
        let mut next = owner.clone();
        next.experience.questions.push(Question {
            id: id.clone(),
            run_id: run_id.clone(),
            block_id: Some(block_id.clone()),
            question: prompt.question,
            options: prompt.options,
            questions: prompt.questions,
            wait,
            answered_ms: None,
            state: QuestionState::Pending,
        });
        app.publish(handle, &next).await?;
        *owner = next;
    }
    loop {
        let notified = handle.interaction.notified();
        let delay = {
            let mut owner = handle.owner.lock().await;
            anyhow::ensure!(!cancel.is_cancelled(), "Cancelled: 用户已停止，未取得回答");
            let index = position(&owner, &id)?;
            let item = &owner.experience.questions[index];
            match &item.state {
                QuestionState::Answered { answer } => return Ok(json!({"answer":answer})),
                QuestionState::Skipped => return Ok(json!({"skipped":true})),
                QuestionState::BatchAnswered {
                    answers,
                    message_id: None,
                } => return Ok(json!({"answers":answers})),
                QuestionState::Continued
                | QuestionState::ReplyQueued { .. }
                | QuestionState::BatchAnswered {
                    message_id: Some(_),
                    ..
                } => {
                    return Ok(json!({"pending":true,"callId":call_id,
                        "message":"用户尚未回答，问题仍可补答。继续处理与此决定无关的工作。"}));
                }
                QuestionState::Cancelled => anyhow::bail!("Cancelled: 用户已停止，未取得回答"),
                QuestionState::Pending => {}
            }
            let now = session::now_millis();
            let deadline = match &item.wait {
                Some(Wait::Running { deadline_ms }) if !has_claim(handle, &id) => {
                    if *deadline_ms <= now {
                        continue_question(app, handle, &mut owner, index).await?;
                        continue;
                    }
                    Some(*deadline_ms)
                }
                // Legacy values are only loaded from already-interrupted runs.
                _ => None,
            };
            deadline.map(|end| Duration::from_millis(end.saturating_sub(now)))
        };
        tokio::select! {
            _ = notified => {}
            _ = cancel.cancelled() => anyhow::bail!("Cancelled: 用户已停止，未取得回答"),
            _ = async {
                if let Some(delay) = delay { tokio::time::sleep(delay).await; }
                else { std::future::pending::<()>().await; }
            } => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    answer: Option<String>,
    #[serde(default)]
    skip: bool,
    answers: Option<Vec<Response>>,
}

fn response(item: &Question, request: Answer) -> anyhow::Result<QuestionState> {
    if item.questions.is_empty() {
        return match (request.answer, request.skip, request.answers) {
            (Some(answer), false, None) => {
                crate::experience::validate_text(&answer)?;
                Ok(QuestionState::Answered { answer })
            }
            (None, true, None) => Ok(QuestionState::Skipped),
            _ => Err(errors::error("InvalidQuestion", "请提交回答或跳过问题")),
        };
    }
    let mut answers = match (request.answer, request.skip, request.answers) {
        (None, false, Some(answers)) if answers.len() == item.questions.len() => answers,
        _ => return Err(errors::error("InvalidQuestion", "请提交整组答案")),
    };
    let mut ordered = Vec::with_capacity(answers.len());
    for question in &item.questions {
        let index = answers
            .iter()
            .position(|answer| answer.id == question.id)
            .ok_or_else(|| errors::error("InvalidQuestion", "答案与问题 ID 不匹配"))?;
        let mut answer = answers.swap_remove(index);
        answer.custom = answer.custom.take().and_then(|text| {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        });
        if let Some(custom) = &answer.custom {
            errors::require(custom.len() <= 32 * 1024, "InvalidQuestion: 自定义回答太长")?;
        }
        let selected: HashSet<_> = answer.selected.iter().collect();
        errors::require(
            selected.len() == answer.selected.len()
                && selected.iter().all(|label| {
                    question
                        .options
                        .iter()
                        .any(|option| &option.label == *label)
                })
                && (question.multi_select
                    || selected.len() + usize::from(answer.custom.is_some()) <= 1),
            "InvalidQuestion: 所选答案与问题选项不匹配",
        )?;
        answer.selected = question
            .options
            .iter()
            .filter(|option| selected.contains(&option.label))
            .map(|option| option.label.clone())
            .collect();
        ordered.push(answer);
    }
    Ok(QuestionState::BatchAnswered {
        answers: ordered,
        message_id: None,
    })
}

pub fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions/{id}/questions/{question}", put(answer))
        .route(
            "/api/sessions/{id}/questions/{question}/wait",
            axum::routing::get(attach_wait).put(expire_wait),
        )
}

fn position(owner: &session::Session, id: &str) -> anyhow::Result<usize> {
    owner
        .experience
        .questions
        .iter()
        .position(|question| question.id == id)
        .ok_or_else(|| errors::error("QuestionNotFound", "问题不存在"))
}

pub struct LateReply {
    pub question_id: String,
    pub answers: Vec<Response>,
    pub message_id: session::MessageId,
}

impl LateReply {
    pub fn admit(self, session: &mut session::Session) -> anyhow::Result<()> {
        let index = position(session, &self.question_id)?;
        let item = &mut session.experience.questions[index];
        errors::require(
            item.state == QuestionState::Continued,
            "AlreadyAnswered: 此问题已经处理",
        )?;
        item.state = QuestionState::BatchAnswered {
            answers: self.answers,
            message_id: Some(self.message_id),
        };
        Ok(())
    }
}

async fn answer(
    State(app): State<Arc<Application>>,
    Path((id, question)): Path<(String, String)>,
    Json(request): Json<Answer>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let index = position(&owner, &question)?;
    let item = &owner.experience.questions[index];
    let state = response(item, request)?;
    let mut next = owner.clone();
    match (&item.state, state) {
        (QuestionState::Pending, state) => {
            errors::require(
                owner.active_run().is_some_and(|run| {
                    run.id == item.run_id && !matches!(run.state, session::RunState::Stopping)
                }),
                "QuestionClosed: 问题已结束",
            )?;
            next.experience.questions[index].state = state;
            next.experience.questions[index].wait = None;
            next.experience.questions[index].answered_ms = Some(session::now_millis());
        }
        (QuestionState::Continued, QuestionState::BatchAnswered { answers, .. }) => {
            errors::require(
                owner.navigation.visibility == crate::navigation::Visibility::Active,
                "ArchivedSession: 请先取消归档，再继续此对话",
            )?;
            let call_id = owner
                .messages
                .iter()
                .filter(|message| message.run_id == item.run_id)
                .flat_map(|message| message.blocks.iter())
                .find_map(|block| match &block.content {
                    session::BlockContent::Tool { call_id, .. }
                        if item.block_id.as_ref() == Some(&block.id) =>
                    {
                        Some(call_id)
                    }
                    _ => None,
                });
            let text = json!({
                "kind":"answer_to_pending_question", "tool":"ask_user_question",
                "callId":call_id, "questions":item.questions, "answers":answers,
            })
            .to_string();
            let message_id = session::MessageId::new();
            if let Some(run) = owner.active_run() {
                next.submit_steering(&run.id, message_id.clone(), text)?;
                next.experience.questions[index].state = QuestionState::ReplyQueued {
                    answers,
                    message_id,
                };
            } else {
                drop(owner);
                let reply = LateReply {
                    question_id: question,
                    answers,
                    message_id,
                };
                crate::agent::start_question_reply(app, handle.clone(), reply, text).await?;
                return Ok(Json(crate::http::session_view(&*handle.owner.lock().await)));
            }
        }
        (QuestionState::Continued, _) | (QuestionState::Cancelled, _) => {
            return Err(errors::error("QuestionClosed", "问题已结束").into());
        }
        (
            QuestionState::BatchAnswered { answers: old, .. }
            | QuestionState::ReplyQueued { answers: old, .. },
            QuestionState::BatchAnswered { answers, .. },
        ) if *old == answers => return Ok(Json(json!(item))),
        (old, state) if *old == state => return Ok(Json(json!(item))),
        _ => return Err(errors::error("AlreadyAnswered", "此问题已经处理").into()),
    }
    app.publish(&handle, &next).await?;
    *owner = next;
    handle.interaction.notify_waiters();
    Ok(Json(crate::http::session_view(&owner)))
}

fn has_claim(handle: &session::SessionHandle, id: &str) -> bool {
    handle
        .question_claims
        .lock()
        .expect("question claims")
        .values()
        .any(|(question, _)| question == id)
}

async fn continue_question(
    app: &Application,
    handle: &session::SessionHandle,
    owner: &mut session::Session,
    index: usize,
) -> anyhow::Result<()> {
    let mut next = owner.clone();
    next.experience.questions[index].state = QuestionState::Continued;
    next.experience.questions[index].wait = None;
    app.publish(handle, &next).await?;
    *owner = next;
    handle.interaction.notify_waiters();
    Ok(())
}

struct Claim {
    handle: Arc<session::SessionHandle>,
    id: uuid::Uuid,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.handle
            .question_claims
            .lock()
            .expect("question claims")
            .remove(&self.id);
        self.handle.interaction.notify_waiters();
    }
}

async fn attach_wait(
    State(app): State<Arc<Application>>,
    Path((id, question)): Path<(String, String)>,
) -> Result<
    Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>>,
    crate::http::HttpError,
> {
    let handle = app.session(&id).await?;
    let owner = handle.owner.lock().await;
    let item = &owner.experience.questions[position(&owner, &question)?];
    let now = session::now_millis();
    let Some(Wait::Running { deadline_ms }) = item.wait else {
        return Err(errors::error("QuestionClosed", "问题已结束等待").into());
    };
    errors::require(
        item.state == QuestionState::Pending
            && (deadline_ms > now || has_claim(&handle, &question)),
        "QuestionClosed: 问题已结束等待",
    )?;
    let claim = Claim {
        handle: handle.clone(),
        id: uuid::Uuid::new_v4(),
    };
    handle
        .question_claims
        .lock()
        .expect("question claims")
        .insert(claim.id, (question.clone(), deadline_ms));
    drop(owner);
    handle.interaction.notify_waiters();
    let stream = async_stream::stream! {
        let claim = claim;
        yield Ok(Event::default().data(json!({"claim":claim.id,"remaining_ms":deadline_ms.saturating_sub(now)}).to_string()));
        loop {
            let notified = handle.interaction.notified();
            let owner = handle.owner.lock().await;
            if !owner.experience.questions.iter().any(|item| item.id == question && item.state == QuestionState::Pending) {
                break;
            }
            drop(owner);
            notified.await;
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
struct Expire {
    claim: uuid::Uuid,
}

async fn expire_wait(
    State(app): State<Arc<Application>>,
    Path((id, question)): Path<(String, String)>,
    Json(request): Json<Expire>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let index = position(&owner, &question)?;
    if owner.experience.questions[index].state == QuestionState::Pending {
        let may_expire = handle
            .question_claims
            .lock()
            .expect("question claims")
            .get(&request.claim)
            .is_some_and(|(id, deadline)| *id == question && session::now_millis() >= *deadline);
        errors::require(may_expire, "QuestionClosed: 倒计时尚未结束或连接已断开")?;
        continue_question(&app, &handle, &mut owner, index).await?;
    }
    Ok(Json(json!(&owner.experience.questions[index])))
}

pub fn reconcile_replies(owner: &mut session::Session) {
    for item in &mut owner.experience.questions {
        let QuestionState::ReplyQueued {
            answers,
            message_id,
        } = &item.state
        else {
            continue;
        };
        let Some(message) = owner
            .messages
            .iter()
            .find(|message| &message.id == message_id)
        else {
            item.state = QuestionState::Continued;
            continue;
        };
        match message.delivery {
            Some(session::SteeringState::Pending) => {}
            Some(session::SteeringState::Withdrawn | session::SteeringState::NotSent) => {
                item.state = QuestionState::Continued;
            }
            Some(session::SteeringState::Included { .. }) | None => {
                item.state = QuestionState::BatchAnswered {
                    answers: answers.clone(),
                    message_id: Some(message_id.clone()),
                };
            }
        }
    }
}
