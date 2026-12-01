import { array, boolean, choice, count, either, isRecord, nullable, number, optional, record, shape, string, unrestricted } from './validation.js';

export const reasoning = choice('default', 'off', 'on', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max');
const control = choice('kobold', 'kobold_qwen', 'chat_template', 'open_ai');
export const capability = either(
  shape({ kind: choice('unknown') }),
  shape({ kind: choice('toggle'), template_hash: string, control }),
  shape({ kind: choice('levels'), levels: array(reasoning), parameters: optional(record(string)), template_hash: string, control }),
);
export const selection = shape({ model: string, reasoning });
export const model = shape({
  id: string, name: string, capability, context_capacity: nullable(count), output_limit: optional(nullable(count)),
});
export const protocol = choice('chat_completions', 'messages');
export const retryPolicy = shape({
  mode: choice('transient', 'all'), retries: count, initial_delay_ms: count,
  maximum_delay_ms: nullable(count), jitter_percent: count, retryable_codes: optional(array(string)),
});
export const connection = shape({
  base_url: string, model: string, context_capacity: count, context_capacity_detected: boolean,
  max_output_tokens: count, model_output_limit: nullable(count), service_version: nullable(string),
  reasoning, reasoning_capability: capability, protocol, retry: retryPolicy,
});
export const permission = choice('read_only', 'ask_every_command', 'remember_exact', 'allow_commands');
export const profile = shape({
  id: string, name: string, connection, capability: nullable(capability), images: boolean,
  has_credential: optional(boolean),
  provider_name: optional(string), credential: optional(string), credential_env: optional(string), credential_source: optional(string),
});
export const settings = shape({ profiles: array(profile), permission });

const outcome = choice('completed', 'failed', 'cancelled', 'interrupted');
const runState = either(
  shape({ kind: choice('preparing', 'compacting', 'requesting'), step: count }),
  shape({ kind: choice('executing_tools'), call_id: string }),
  shape({ kind: choice('stopping') }),
  shape({ kind: choice('finished'), outcome }),
);
export const budget = shape({
  capacity: count, input_tokens: count, output_reserve: count, safety_margin: count, hard_input_limit: count, trigger: count,
  counting: choice('estimated_utf8_bytes_plus_message_overhead', 'estimated_ascii_4_non_ascii_utf8_2_plus_overhead', 'koboldcpp_chat_template'),
});
const fileChange = shape({ path: string, eligibility: choice('tracked', 'externally_modified'), confirmation: choice('unknown', 'confirmed'), after: unrestricted });
const undoProblem = shape({ path: string, reason: string });
export const undoReport = shape({
  outcome: choice('complete', 'conflict', 'partial'), restored: array(string), conflicts: array(undoProblem), failed: array(undoProblem),
});
export const run = shape({
  id: string, state: runState, connection, error: nullable(string), budget: nullable(budget),
  finished_ms: nullable(count), final_message_id: nullable(string), files: array(fileChange), undo: nullable(undoReport),
});
const usage = shape({
  prompt_tokens: optional(count), completion_tokens: optional(count), total_tokens: optional(count),
  input_tokens: optional(count), output_tokens: optional(count),
  prompt_tokens_details: optional(nullable(shape({ cached_tokens: optional(count) }))),
  completion_tokens_details: optional(nullable(shape({ reasoning_tokens: optional(count) }))),
});
export const toolTiming = shape({ started_ms: count, elapsed_ms: nullable(count) });
export const toolBlock = shape({
  id: string, kind: choice('tool'), name: string, call_id: string, arguments: string,
  state: choice('preparing', 'running', 'ok', 'error', 'stopped'), result: unrestricted,
  output_id: nullable(string), timing: optional(toolTiming),
});
export const block = either(shape({ id: string, kind: choice('text', 'reasoning'), text: string }), toolBlock);
const delivery = either(
  shape({ kind: choice('pending', 'withdrawn', 'not_sent') }),
  shape({ kind: choice('included'), step: count }),
);
export const message = shape({
  id: string, run_id: string, role: choice('user', 'assistant', 'summary'), blocks: array(block), step: count,
  delivery: nullable(delivery), finish_reason: nullable(string), created_ms: nullable(count), usage: nullable(usage),
});
export const shell = shape({ executable: string, version: string });
export const decision = choice('allow_once', 'allow_session_exact_command', 'deny');
const binding = shape({
  project: string, session_id: string, command: string, cwd: string, shell, mode: choice('noninteractive', 'interactive'),
});
const commandOutcome = either(
  shape({ kind: choice('exited'), code: nullable(number) }),
  shape({ kind: choice('spawn_failed', 'failed'), message: string }),
  shape({ kind: choice('denied', 'timed_out', 'cancelled', 'interrupted') }),
);
const commandState = either(
  shape({ kind: choice('awaiting_approval', 'launching') }),
  shape({ kind: choice('running'), pid: count }),
  shape({ kind: choice('finished'), outcome: commandOutcome }),
);
export const progress = shape({
  received_bytes: count, saved_bytes: count, tail: string, stderr_tail: string, truncated: boolean, encoding_loss: boolean,
});
export const command = shape({
  id: string, run_id: string, call_id: string, output_id: string, binding, timeout_seconds: count, state: commandState,
  decision: nullable(decision), permission_source: nullable(string), output: progress, terminal_id: optional(string),
});
const exactPermission = shape({ command_id: string, binding });
const sessionNavigation = shape({
  pinned: boolean, visibility: choice('active', 'archived'), renamed: boolean,
  reading: nullable(shape({ run_id: string, read: boolean })),
});
const sessionStatus = either(
  shape({ kind: choice('idle') }),
  shape({ kind: choice('running', 'awaiting_approval'), run_id: string }),
  shape({ kind: choice('finished'), run_id: string, outcome }),
);
export const summary = shape({
  id: string, title: string, project: string, updated_ms: count, blank: boolean, status: sessionStatus, navigation: sessionNavigation,
});
export const groupBy = choice('workspace', 'workspace_tree', 'flat');
export const orderBy = choice('updated', 'manual');
export const archivedFilter = choice('default', 'show', 'only');
export const navigation = shape({
  version: count, projects: array(string), project_names: record(string), project_created_ms: record(count),
  group_by: groupBy, order_by: orderBy, archived_filter: archivedFilter, collapsed: array(string), session_orders: record(array(string)),
});
export const sessionList = shape({ sessions: array(summary), navigation });
export const sessionAction = either(
  shape({ action: choice('pin'), pinned: boolean }),
  shape({ action: choice('archive', 'restore') }),
  shape({ action: choice('read'), run_id: string, read: boolean, manual: boolean }),
  shape({ action: choice('rename'), title: string }),
);
export const navigationAction = either(
  shape({ action: choice('rename_project'), project: string, title: string }),
  shape({ action: choice('add_project', 'remove_project'), project: string }),
  shape({ action: choice('collapse'), project: string, collapsed: boolean }),
  shape({ action: choice('reorder_projects'), order: array(string) }),
  shape({ action: choice('reorder'), key: string, order: array(string) }),
  shape({ action: choice('view'), group_by: groupBy, order_by: orderBy, archived_filter: archivedFilter }),
);
export const attachment = shape({ id: string, name: string, bytes: count, mime: string });
const origin = shape({ session_id: string, message_id: string, title: string, inherited_through: optional(string) });
const queueState = either(
  shape({ kind: choice('pending', 'sending', 'removed') }),
  shape({ kind: choice('held'), reason: string }),
  shape({ kind: choice('included'), run_id: string }),
);
export const queueItem = shape({ id: string, text: string, attachments: array(string), state: queueState });
export const planItem = shape({ text: string, state: choice('pending', 'running', 'done', 'cancelled') });
export const questionItem = shape({
  id: string, question: string, header: optional(string), detail: optional(string),
  options: array(shape({ label: string, description: optional(string) })), multi_select: boolean,
});
export const answer = shape({ id: string, selected: array(string), custom: optional(string) });
export const questionState = either(
  shape({ kind: choice('pending', 'skipped', 'cancelled', 'continued') }),
  shape({ kind: choice('answered'), answer: string }),
  shape({ kind: choice('batch_answered'), answers: array(answer), message_id: optional(string) }),
  shape({ kind: choice('reply_queued'), answers: array(answer), message_id: string }),
);
const wait = either(
  shape({ kind: choice('held') }),
  shape({ kind: choice('running'), deadline_ms: count }),
  shape({ kind: choice('paused'), remaining_ms: count, lease_until_ms: count, client: string }),
);
export const question = shape({
  id: string, run_id: string, block_id: optional(string), question: optional(string), options: optional(array(string)),
  questions: optional(array(questionItem)), wait: optional(wait), answered_ms: optional(count), state: questionState,
});
const compactionAttempt = either(
  shape({ kind: choice('none') }),
  shape({ kind: choice('running'), run_id: string }),
  shape({ kind: choice('committed'), run_id: string, covered_messages: count, input_before: count, input_after: count }),
  shape({ kind: choice('failed', 'skipped'), run_id: string, reason: string }),
);
const projection = shape({ summary_message_id: nullable(string), last_attempt: compactionAttempt });
const experience = shape({
  origin: nullable(origin), profile_id: nullable(string), permission: nullable(permission), queue: array(queueItem),
  attachments: array(attachment), message_attachments: record(array(string)), plan: array(planItem),
  questions: array(question), parent_task: nullable(origin),
});
export const draft = shape({ text: string, restored_ids: array(string) });
const turnOutline = record(shape({ prompt: optional(string), response: optional(string) }));
const sessionFields = {
  title: string, project: string, created_ms: count, model_selection: nullable(selection), navigation: sessionNavigation,
  commands: array(command), runs: array(run), draft, experience, permissions: array(exactPermission), projection,
  summary, model_name: nullable(string), retry_run: nullable(string),
  history_offset: optional(count), turn_outline: optional(turnOutline),
};
export const session = shape({ ...sessionFields, id: string, messages: array(message) });
export const sessionIdentity = shape({ id: string, project: string });
const metadata = shape({
  id: string, title: optional(string), project: optional(string), created_ms: optional(count),
  model_selection: optional(nullable(selection)), navigation: optional(sessionNavigation), commands: optional(array(command)),
  runs: optional(array(run)), draft: optional(draft), experience: optional(experience), projection: optional(projection),
  permissions: optional(array(exactPermission)), summary: optional(summary), model_name: optional(nullable(string)),
  retry_run: optional(nullable(string)), history_offset: optional(count), turn_outline: optional(turnOutline),
});
/** @param {unknown} value @returns {value is never} */
const absent = value => false;
const messageChange = shape({ index: count, message });
const commandChange = shape({ index: count, command });
export const patch = either(
  shape({ session: metadata, messages: array(messageChange), message_count: count, command_count: count, commands: array(commandChange) }),
  shape({ session: metadata, messages: array(messageChange), message_count: count, command_count: optional(absent), commands: optional(absent) }),
);
export const bootstrap = shape({ connection: nullable(connection), model_name: nullable(string), stage: count, shell });
export const userError = shape({ message: string, code: optional(string), details: optional(unrestricted) });
export const errorEnvelope = shape({ error: either(string, userError) });
export const connectionResult = shape({ connection, model_name: string });
export const profileResult = shape({ connection, model_name: string, capability_override: nullable(capability) });
export const catalog = shape({ base_url: string, data: array(model) });
export const searchHits = shape({ hits: array(shape({ session_id: string, snippet: string })) });
export const tasks = shape({ tasks: array(summary) });
export const terminalShells = shape({ shells: array(shape({ id: string, title: string })) });
export const terminalInfo = shape({ id: string, title: nullable(string) });
const terminalState = either(shape({ kind: choice('running', 'closing') }), shape({ kind: choice('exited'), code: count }), shape({ kind: choice('failed'), message: string }));
export const terminalOutput = shape({ id: string, title: nullable(string), state: nullable(terminalState),
  data: string, next: count, truncated: boolean, writable: boolean, agent: optional(boolean) });
export const terminalTitle = shape({ title: string });
export const pickerResult = either(
  shape({ kind: choice('selecting', 'cancelled'), id: string }),
  shape({ kind: choice('failed'), id: string, message: string }),
  shape({ kind: choice('selected'), id: string, path: string }),
);
export const pickerOperation = shape({ id: string, kind: choice('directory', 'file'), initial: string, session_id: nullable(string) });
export const fileEntry = shape({ path: string, kind: choice('file', 'directory') });
export const fileList = shape({ entries: array(fileEntry), complete: boolean, truncation: array(string) });
export const fileRange = shape({ start_line: count, end_line: count, start_byte: count, end_byte: count,
  starts_mid_line: optional(boolean), ends_mid_line: optional(boolean) });
const pathPage = shape({ path: string, offset: count, limit: optional(count) });
const filePageUnit = choice('lines', 'utf8_bytes');
export const fileRead = shape({
  path: string, content: string, range: fileRange, file_bytes: count, complete: boolean, unit: optional(filePageUnit),
  version: optional(string), next: optional(nullable(pathPage)), output_id: optional(string), read_reference: optional(string),
});
export const filePreview = shape({
  path: string, content: string, range: fileRange, file_bytes: count, complete: boolean, unit: filePageUnit,
  version: string, next: optional(nullable(pathPage)),
});
export const matchItem = shape({ path: string, line: count, content: string, line_truncated: boolean });
export const searchResult = shape({ matches: array(matchItem), complete: boolean });
export const fileApplications = shape({ applications: array(shape({ id: string, label: string })) });
export const htmlPreview = shape({ url: string });
export const context = shape({ system: count, tools: count, messages: count });
export const fileDiff = shape({
  path: string, diff: string, added: count, removed: count, eligibility: choice('tracked', 'externally_modified'),
  confirmation: choice('unknown', 'confirmed'),
});
export const changes = shape({ run_id: string, files: array(fileDiff), undo: nullable(undoReport), project_busy: boolean, notice: string });
export const runId = shape({ run_id: string });
const retryAttempt = shape({ elapsed_ms: count, delay_ms: count, error: string });
const requestTiming = shape({ first_token_ms: nullable(count), decode_ms: nullable(count), retries: array(retryAttempt) });
const trajectoryEvent = shape({ id: string, message_id: string, run_id: optional(string), role: choice('user', 'assistant', 'summary'),
  kind: choice('text', 'reasoning', 'tool'), preview: string, started_ms: nullable(count), elapsed_ms: nullable(count), state: nullable(string),
  attachments: array(attachment) });
const trajectoryRow = shape({ id: string, run_id: string, kind: choice('coding', 'summary'), started_ms: count, input_tokens: count,
  elapsed_ms: nullable(count), usage: nullable(usage), status: choice('running', 'completed', 'cancelled', 'interrupted', 'failed'),
  timing: optional(nullable(requestTiming)), step: optional(nullable(count)), events: array(trajectoryEvent) });
export const trajectory = shape({ requests: array(trajectoryRow), standalone: array(trajectoryEvent),
  next: nullable(count), earlier: nullable(string) });
export const trajectoryMatches = shape({ requests:array(string), records:array(string) });
export const trajectoryDetail = shape({ input: unrestricted, output: optional(array(block)), commands: optional(array(command)),
  attachments: optional(array(attachment)), result: optional(nullable(shape({ output: optional(unrestricted), error: optional(string),
    usage: optional(nullable(usage)), timing: optional(requestTiming) }))) });
export const outputPage = shape({ content: string, complete: boolean, next: optional(nullable(shape({ output_id: string, offset: count, limit: optional(count) }))) });
export const stoppedRun = nullable(run);
export const toolArguments = shape({
  path: optional(string), command: optional(string), pattern: optional(string), output_id: optional(string),
  replacements: optional(array(shape({ old_string: string, new_string: string }))),
  question: optional(string), options: optional(array(string)), questions: optional(array(questionItem)),
});
export const toolDetails = shape({
  range: optional(fileRange), version: optional(string), file_bytes: optional(count), notice: optional(string),
  error: optional(either(string, userError)), change: optional(fileDiff), plan: optional(array(planItem)),
  answer: optional(string), skipped: optional(boolean), answers: optional(array(answer)),
  session_id: optional(string), title: optional(string),
});
export const editMatches = shape({ matches: array(either(
  shape({ kind: choice('exact', 'line_end_whitespace', 'full_content') }),
  shape({ kind: choice('uniform_space_indent'), delta: number }),
)) });
export const fileOpened = shape({ opened: boolean });
export const revoked = shape({ revoked: boolean });
export const terminalClosed = shape({ closed: boolean });
export const terminalSized = shape({ resized: boolean });
export const terminalClaimed = shape({ writable: boolean });
export const terminalAccepted = shape({ accepted: boolean });
export { isRecord };

export const performance = shape({
  turns: count, steps: count, model_ms: count, tool_ms: count, first_token_ms: count, first_token_steps: count,
  decode_ms: count, decode_tokens: count, uncached_input: count, cached_input: count, cache_write: count,
  output: count, metered_input: count, metered_hits: count, unmetered_input: count,
});

export const gitCounts = shape({ files:count, added:count, removed:count });
export const gitSummary = either(
  shape({ kind:choice('none') }),
  shape({ kind:choice('unavailable'), message:string }),
  shape({ kind:choice('ready'), branch:nullable(string), head:nullable(string), default_base:nullable(string), project_prefix:string,
    branches:array(shape({ name:string, reference:string })), counts:nullable(gitCounts) }),
);
export const gitDiff = shape({
  files:array(shape({ path:string, old_path:nullable(string), added:count, removed:count, patch:string, version:string, layer:choice("test","interface","implementation"),
    kind:choice('added','deleted','renamed','modified','binary','untracked') })),
  omitted:count,
});

export const gitCommits = shape({ commits:array(shape({id:string,subject:string})) });
export const gitContext = shape({ lines:array(string) });
