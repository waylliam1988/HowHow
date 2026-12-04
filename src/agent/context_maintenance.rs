use super::{check_cancel, same_context};
use crate::errors::ErrorCode;
use crate::{application::Application, context, provider, session};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
async fn measured_budget(
    app: &Application,
    connection: &provider::Connection,
    request: &Value,
    cancel: &CancellationToken,
) -> anyhow::Result<context::RequestBudget> {
    let mut budget = context::measure_request(connection, request);
    if context::has_images(request) {
        check_cancel(cancel).await?;
        return Ok(budget);
    }
    let count = tokio::select! {_=cancel.cancelled()=>{check_cancel(cancel).await?;None},count=provider::count_request(&app.client,connection,request)=>count?};
    if let Some(count) = count {
        budget.input_tokens = count;
        budget.counting = context::TokenCounting::KoboldTemplate;
    }
    Ok(budget)
}
struct ContextWork {
    reduced_outputs: Vec<String>,
    summaries: Vec<(context::CompactionSelection, provider::Generation)>,
}

pub(super) struct PreparedRequest {
    pub(super) source: session::Session,
    pub(super) request: Value,
    pub(super) budget: context::RequestBudget,
}

pub(super) struct ContextMaintenance<'a> {
    pub(super) app: &'a Application,
    pub(super) connection: &'a provider::Connection,
    pub(super) run_id: &'a session::RunId,
    pub(super) session_id: &'a session::SessionId,
    pub(super) step: u32,
    pub(super) instructions: &'a str,
    pub(super) image_directory: Option<&'a std::path::Path>,
    pub(super) shell_guidance: &'a str,
    pub(super) cancel: &'a CancellationToken,
}

impl ContextMaintenance<'_> {
    pub(super) async fn measure_current(
        &self,
        handle: &session::SessionHandle,
    ) -> anyhow::Result<PreparedRequest> {
        let source = handle.owner.lock().await.clone();
        let (request, budget) = self.build_and_measure(&source).await?;
        Ok(PreparedRequest {
            source,
            request,
            budget,
        })
    }

    async fn build_and_measure(
        &self,
        session: &session::Session,
    ) -> anyhow::Result<(Value, context::RequestBudget)> {
        let request = provider::request(
            self.connection,
            context::build_messages(
                session,
                self.run_id,
                self.instructions,
                self.shell_guidance,
                true,
                self.image_directory,
            ),
            provider::ToolSet::for_session(session).with_vision(self.image_directory.is_some()),
        );
        let budget = measured_budget(self.app, self.connection, &request, self.cancel).await?;
        Ok((request, budget))
    }

    async fn budget(&self, session: &session::Session) -> anyhow::Result<context::RequestBudget> {
        let (_, budget) = self.build_and_measure(session).await?;
        Ok(budget)
    }

    async fn select(
        &self,
        session: &session::Session,
        budget: &context::RequestBudget,
        fixed: &[Value],
        latest_user_id: Option<&session::MessageId>,
        fixed_input_tokens: usize,
    ) -> anyhow::Result<Option<context::CompactionSelection>> {
        let spans = context::closed_spans(session, self.image_directory);
        let input_target = fixed_input_tokens + budget.recent_tokens(fixed_input_tokens);
        let (latest_user, system) = match fixed.split_last() {
            Some((user, system)) if user["role"] == "user" => (Some(user), system),
            _ => (None, fixed),
        };
        let user_span =
            latest_user_id.and_then(|id| spans.iter().position(|span| span.message.id == *id));
        let (mut low, mut high) = (0, spans.len());
        while low < high {
            let middle = (low + high) / 2;
            let messages = system
                .iter()
                .cloned()
                .chain(context::omitted_instruction_message(
                    session,
                    &spans[..middle],
                ))
                .chain(
                    spans[middle..]
                        .iter()
                        .flat_map(|span| span.wire.iter().cloned()),
                )
                .chain(
                    latest_user
                        .filter(|_| user_span.is_none_or(|index| index < middle))
                        .cloned(),
                )
                .collect();
            let request = provider::request(
                self.connection,
                messages,
                provider::ToolSet::for_session(session).with_vision(self.image_directory.is_some()),
            );
            let count = measured_budget(self.app, self.connection, &request, self.cancel).await?;
            if count.input_tokens <= input_target {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        Ok(context::select_range(session, &spans, low, false)
            .or_else(|| context::select_range(session, &spans, spans.len(), true)))
    }

    async fn generate_summary(
        &self,
        connection: &provider::Connection,
        request: Value,
        input_tokens: usize,
    ) -> anyhow::Result<provider::Generation> {
        let id = session::MessageId::new();
        let trace = crate::trajectory::Request::new(
            self.session_id.clone(),
            id.clone(),
            self.run_id.clone(),
            "summary",
            input_tokens,
            &request,
        );
        if let Err(error) = self.app.store.start_model_request(trace).await {
            eprintln!("保存整理请求失败：{error:#}");
        }
        let started = std::time::Instant::now();
        let timing = tokio::sync::Mutex::new(provider::Timing::default());
        let (sender, mut receiver) = mpsc::channel(1);
        let drain = async { while receiver.recv().await.is_some() {} };
        let result = provider::stream_generation(
            &self.app.client,
            connection,
            request,
            self.cancel,
            sender,
            &timing,
        );
        let (generation, ()) = tokio::join!(result, drain);
        crate::trajectory::settle(
            self.app,
            self.session_id,
            &id,
            started,
            &generation,
            true,
            &timing.into_inner(),
        )
        .await;
        let generation = generation?;
        crate::errors::require(
            generation.finish_reason.as_deref() == Some("stop")
                && generation.tool_count() == 0
                && !generation.text().trim().is_empty(),
            ErrorCode::InvalidSummary,
            "摘要为空、截断或包含工具调用",
        )?;
        Ok(generation)
    }

    async fn summarize(
        &self,
        selection: &context::CompactionSelection,
        trigger: usize,
    ) -> anyhow::Result<provider::Generation> {
        if !selection.replaced_summaries.is_empty() {
            let (connection, request) =
                context::summary_request(self.connection, &selection.source, trigger);
            let input = measured_budget(self.app, &connection, &request, self.cancel).await?;
            crate::errors::require(
                input.input_tokens
                    <= input
                        .capacity
                        .saturating_sub(connection.max_output_tokens + input.safety_margin),
                ErrorCode::SummaryCannotFit,
                "合并摘要的输入超过上下文容量",
            )?;
            return self
                .generate_summary(&connection, request, input.input_tokens)
                .await;
        }
        let mut text = selection.source.as_str();
        if let Some(encoded) = selection.encoded_source.as_deref() {
            let (connection, original_request) =
                context::summary_request(self.connection, text, trigger);
            let (_, encoded_request) = context::summary_request(self.connection, encoded, trigger);
            let (original_count, encoded_count) = tokio::try_join!(
                measured_budget(self.app, &connection, &original_request, self.cancel),
                measured_budget(self.app, &connection, &encoded_request, self.cancel),
            )?;
            if encoded_count.input_tokens <= original_count.input_tokens {
                text = encoded;
            }
        }
        let source: Vec<_> = text.chars().collect();
        let mut offset = 0;
        let mut summaries = Vec::new();
        let mut usage = None;
        while offset < source.len() {
            let mut size = source.len() - offset;
            let (connection, request, input_tokens) = loop {
                let chunk: String = source[offset..offset + size].iter().collect();
                let (connection, request) =
                    context::summary_request(self.connection, &chunk, trigger);
                let budget = measured_budget(self.app, &connection, &request, self.cancel).await?;
                if budget.input_tokens <= budget.hard_input_limit {
                    break (connection, request, budget.input_tokens);
                }
                crate::errors::require(
                    size > 128,
                    ErrorCode::SummaryCannotFit,
                    "摘要指令超过输入容量",
                )?;
                let target = (size as u128 * budget.hard_input_limit as u128 * 92)
                    / (budget.input_tokens as u128 * 100);
                size = (size - 1).min((target as usize).max(128));
            };
            let generation = self
                .generate_summary(&connection, request, input_tokens)
                .await?;
            let text = generation.text();
            usage = generation.usage;
            summaries.push(text.trim().to_owned());
            offset += size;
        }
        let text = summaries.join("\n\n");
        crate::errors::require(
            !text.is_empty() && text.chars().count() <= 32_000,
            ErrorCode::InvalidSummary,
            "摘要为空或过长",
        )?;
        Ok(provider::Generation {
            blocks: vec![session::Block {
                id: session::BlockId::new(),
                content: session::BlockContent::Text { text },
            }],
            finish_reason: Some("stop".into()),
            usage,
        })
    }

    async fn prepare(
        &self,
        handle: &session::SessionHandle,
        source: &session::Session,
        mut budget: context::RequestBudget,
        fixed: &[Value],
        latest_user_id: Option<&session::MessageId>,
        fixed_input_tokens: usize,
    ) -> anyhow::Result<ContextWork> {
        let mut next = source.clone();
        let original_budget = budget.clone();
        let mut work = ContextWork {
            reduced_outputs: Vec::new(),
            summaries: Vec::new(),
        };
        while budget.input_tokens > budget.hard_input_limit {
            if context::reduce_old_outputs(&mut next, 1, self.image_directory) {
                let reduced = self.budget(&next).await?;
                if reduced.input_tokens < budget.input_tokens {
                    budget = reduced;
                    work.reduced_outputs
                        .clone_from(&next.projection.reduced_output_ids);
                    continue;
                }
                next.projection
                    .reduced_output_ids
                    .clone_from(if work.reduced_outputs.is_empty() {
                        &source.projection.reduced_output_ids
                    } else {
                        &work.reduced_outputs
                    });
            }
            let selection = self
                .select(&next, &budget, fixed, latest_user_id, fixed_input_tokens)
                .await?
                .ok_or_else(|| {
                    crate::errors::error(
                        ErrorCode::ContextCannotFit,
                        "没有可整理的历史消息，已保留原文",
                    )
                })?;
            if work.summaries.is_empty() {
                let mut owner = handle.owner.lock().await;
                check_cancel(self.cancel).await?;
                let run = owner.active_run_mut(self.run_id)?;
                run.state = session::RunState::Compacting { step: self.step };
                run.budget = Some(original_budget.clone());
                owner.projection.last_attempt = context::CompactionAttempt::Running {
                    run_id: self.run_id.clone(),
                };
                self.app.publish(handle, &owner).await?;
            }
            let summary = self.summarize(&selection, budget.trigger).await?;
            context::stage_summary(&mut next, self.run_id, &selection, &summary)?;
            let after = self.budget(&next).await?;
            crate::errors::require(
                after.input_tokens < budget.input_tokens,
                ErrorCode::SummaryNotSmaller,
                "整理没有缩短实际输入，已保留原文",
            )?;
            budget = after;
            work.summaries.push((selection, summary));
        }
        Ok(work)
    }

    async fn install(
        &self,
        handle: &session::SessionHandle,
        work: &ContextWork,
    ) -> anyhow::Result<()> {
        if work.reduced_outputs.is_empty() && work.summaries.is_empty() {
            return Ok(());
        }
        loop {
            check_cancel(self.cancel).await?;
            let source = handle.owner.lock().await.clone();
            let mut next = source.clone();
            for id in &work.reduced_outputs {
                if !next.projection.reduced_output_ids.contains(id) {
                    next.projection.reduced_output_ids.push(id.clone());
                }
            }
            for (selection, summary) in &work.summaries {
                context::stage_summary(&mut next, self.run_id, selection, summary)?;
            }
            let before = self.budget(&source).await?;
            let after = self.budget(&next).await?;
            context::apply_measured_compaction(&mut next, &before, &after)?;
            if work.summaries.is_empty() {
                // A receipt-only recovery has no summary card to update.
                next.projection
                    .last_attempt
                    .clone_from(&source.projection.last_attempt);
            }
            let mut owner = handle.owner.lock().await;
            check_cancel(self.cancel).await?;
            if !same_context(&source, &owner) {
                continue;
            }
            let additions = next.messages.split_off(source.messages.len());
            // Rebase only the measured changes. A draft or navigation edit may have arrived.
            let mut candidate = owner.clone();
            candidate.messages.extend(additions);
            candidate.projection = next.projection;
            let run = candidate
                .runs
                .last_mut()
                .filter(|run| run.id == *self.run_id)
                .ok_or_else(|| {
                    crate::errors::error(ErrorCode::SummaryRunChanged, "SummaryRunChanged")
                })?;
            run.budget = Some(after);
            self.app.publish(handle, &candidate).await?;
            *owner = candidate;
            return Ok(());
        }
    }
}

pub(super) async fn prepare_request_context(
    maintenance: &ContextMaintenance<'_>,
    handle: &session::SessionHandle,
) -> anyhow::Result<Option<PreparedRequest>> {
    let PreparedRequest {
        source,
        request,
        budget,
    } = maintenance.measure_current(handle).await?;
    if budget.input_tokens <= budget.hard_input_limit {
        return Ok(Some(PreparedRequest {
            source,
            request,
            budget,
        }));
    }
    drop(request);
    let projection = context::project_messages(
        &source,
        maintenance.run_id,
        maintenance.instructions,
        maintenance.shell_guidance,
        true,
        maintenance.image_directory,
    );
    let (latest_user_id, latest_user) = projection.latest_user.unzip();
    let fixed: Vec<_> = projection
        .messages
        .into_iter()
        .enumerate()
        .filter_map(|(index, message)| {
            (message["role"] == "system" || Some(index) == latest_user).then_some(message)
        })
        .collect();
    let minimum = provider::request(
        maintenance.connection,
        fixed
            .iter()
            .cloned()
            .chain(context::current_instruction_message(&source))
            .collect(),
        provider::ToolSet::for_session(&source).with_vision(maintenance.image_directory.is_some()),
    );
    let minimum = measured_budget(
        maintenance.app,
        maintenance.connection,
        &minimum,
        maintenance.cancel,
    )
    .await?;
    crate::errors::require(
        minimum.input_tokens <= minimum.hard_input_limit,
        ErrorCode::ContextCannotFit,
        "当前请求、系统指令和工具定义已超出输入预算，已保留原文",
    )?;
    let result = async {
        let work = maintenance
            .prepare(
                handle,
                &source,
                budget,
                &fixed,
                latest_user_id.as_ref(),
                minimum.input_tokens,
            )
            .await?;
        maintenance.install(handle, &work).await
    }
    .await;
    let mut owner = handle.owner.lock().await;
    check_cancel(maintenance.cancel).await?;
    owner.active_run_mut(maintenance.run_id)?.state = session::RunState::Preparing {
        step: maintenance.step,
    };
    if let Err(error) = &result {
        owner.projection.last_attempt = context::CompactionAttempt::Failed {
            run_id: maintenance.run_id.clone(),
            reason: error.to_string(),
        };
    } else if matches!(&owner.projection.last_attempt,
        context::CompactionAttempt::Running { run_id } if run_id == maintenance.run_id)
    {
        owner.projection.last_attempt = source.projection.last_attempt;
    }
    maintenance.app.publish(handle, &owner).await?;
    result?;
    Ok(None)
}
