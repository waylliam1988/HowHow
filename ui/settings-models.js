/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Connection} Connection */
/** @typedef {import('../types/contracts.js').Model} Model */
/** @typedef {import('../types/contracts.js').Profile} Profile */
/** @typedef {import('../types/contracts.js').Reasoning} Reasoning */
/** @typedef {Omit<Profile,'connection'|'images'|'capability'|'credential_env'> & {connection: Partial<Connection> & Pick<Connection,'base_url'|'model'>, images?:boolean, credential_env?: string | null, capability?:Profile['capability']}} EditableProfile */
/** @typedef {{profiles: EditableProfile[], permission: import('../types/contracts.js').Permission}} SettingsConfig */
/** @typedef {{getSession:()=>Session|null, getConnection:()=>Connection|null, openConnection:()=>void,
 * onSession:(data:Session)=>void, notify:(message:string)=>void, close:()=>void, save:()=>Promise<void>}} ModelSettingsOptions */
import * as wire from './contracts.js';
import { errorMessage } from './validation.js';
import { element, focusWithoutRing, icon, requiredElement } from './dom.js';
import { request } from './api.js';
import { tip } from './popups.js';
import { formDialog } from './dialogs.js';
import { input, numberInput, select } from './settings-fields.js';
/** @param {string} label @param {HTMLElement} field @param {string} [description] */
function modelField(label, field, description) {
  const row = element('label', 'howhow-model-field');
  row.append(element('span', 'howhow-model-label', label), field);
  if (description) row.append(element('span', 'font-desc', description));
  return row;
}

/** @param {string | Node} field */
function modelCheck(field) {
  const control = element('span', 'howhow-model-check');
  const mark = icon('check-outline', 12);
  mark.classList.add('howhow-model-check-mark');
  control.append(field, mark);
  return control;
}

/** @param {HTMLElement} host @param {Pick<Model,'context_capacity'> | null | undefined} [model] @param {number | string | null | undefined} [fallback] */
export function renderModelCapacity(host, model, fallback) {
  host.replaceChildren();
  if (!model) return;
  if (model.context_capacity) {
    const status = element('p', 'detail-metadata', `上下文容量 ${model.context_capacity.toLocaleString()} token（自动检测）`);
    status.setAttribute('role', 'status');
    host.append(status);
    return;
  }
  const label = element('label', 'howhow-profile-field', '上下文容量（服务未报告）');
  const field = element('input', 'field-input');
  field.type = 'number';
  field.name = 'context_capacity';
  field.min = '2048';
  field.max = '2097152';
  field.required = true;
  field.value = String(fallback || '');
  label.append(field);
  host.append(label);
}
/** @param {HTMLElement} host @param {SettingsConfig} current @param {ModelSettingsOptions} options */
export function renderModelSettings(host, current, { getSession, getConnection, openConnection, onSession, notify, close, save }) {
  const section = element('section', 'howhow-model-settings');
  const title = element('h2', 'howhow-model-settings-title', '模型');
  const list = element('div', 'howhow-provider-list');
  const message = element('p', 'dialog-error');
  message.role = 'alert';
  message.hidden = true;
  section.append(title, list, message);
  host.append(section);
  /** @param {EditableProfile} profile */
  function edit(profile) {
    const form = element('form', 'howhow-profile-editor howhow-provider-editor');
    const error = element('p', 'dialog-error');
    error.role = 'alert';
    const values = { ...profile, connection: { ...profile.connection } };
    const heading = element('h3', 'howhow-provider-name', profile.name || '添加模型');
    const customSettings = element('details', 'howhow-model-customized');
    const customBody = element('div', 'howhow-model-customized-body');
    customSettings.open = !current.profiles.some(row => row.id === profile.id);
    customSettings.append(element('summary', 'howhow-model-disclosure', '自定义设置'), customBody);
    const endpoint = input(values.connection.base_url, value => { values.connection.base_url = value; }, { type: 'url' });
    const name = input(values.name, value => { values.name = value; });
    const model = input(values.connection.model, value => { values.connection.model = value; });
    for (const [field, key] of /** @type {const} */ ([[endpoint, 'base_url'], [name, 'name'], [model, 'model']])) {
      field.required = true;
      field.name = key;
    }
    const credential = input('', value => { if (value) values.credential = value; else delete values.credential; }, { type: 'password' });
    credential.autocomplete = 'new-password';
    credential.placeholder = profile.has_credential ? '已保存，输入以更换' : '可选';
    credential.addEventListener('change', () => void detectCapacity());
    form.append(heading, modelField('API 密钥', credential));
    const environment = input(values.credential_env ?? '', value => {
      if (value.trim()) values.credential_env = value.trim();
      else values.credential_env = null;
    });
    environment.ariaLabel = 'API 密钥环境变量';
    environment.addEventListener('change', () => void detectCapacity());
    customBody.append(modelField('API 密钥环境变量', environment, '未保存密钥时，从 HowHow 服务进程的环境读取。'));
    customBody.append(modelField('API 协议', select([
      ['chat_completions', 'OpenAI Chat Completions'], ['messages', 'Anthropic Messages'],
    ], values.connection.protocol ?? 'chat_completions', protocol => {
      values.connection.protocol = protocol;
      values.connection.reasoning = 'default';
      void detectCapacity();
    })), modelField('API 地址', endpoint, '仅支持 localhost 或局域网私有 IP。云端模型请填写本机或局域网代理地址。'));
    /** @type {Connection['retry']} */
    const retry = { mode: 'transient', retries: 0, initial_delay_ms: 500,
      maximum_delay_ms: null, jitter_percent: 0, ...values.connection.retry };
    values.connection.retry = retry;
    const retryBody = element('div', 'howhow-retry-body');
    const statusCodes = element('fieldset', 'howhow-retry-codes');
    statusCodes.append(element('legend', 'howhow-model-label', '要重试的错误'));
    /** @type {[string,string][]} */
    const codes = [['TRANSPORT', '传输失败'], ['TIMEOUT', '请求超时'], ['429', '请求限流'], ['5XX', '服务端错误']];
    const standardCodes = codes.map(([code]) => code);
    let chosenCodes = retry.retryable_codes ?? standardCodes;
    const custom = element('input', 'field-input');
    custom.placeholder = custom.ariaLabel = '自定义 HTTP 错误码';
    custom.inputMode = 'numeric';
    const addCode = element('button', 'button-button button-outline button-md', '添加');
    addCode.type = 'button';
    addCode.disabled = true;
    const codeEntry = element('div', 'howhow-retry-code-entry');
    codeEntry.append(custom, addCode);
    const codeList = element('div', 'howhow-retry-codeList');
    const retryError = element('p', 'dialog-error');
    retryError.role = 'alert';
    statusCodes.append(codeList, codeEntry, retryError);
    function saveCodes() {
      if (retry.mode === 'all') { delete retry.retryable_codes; return; }
      if (standardCodes.length === chosenCodes.length && standardCodes.every(code => chosenCodes.includes(code))) delete retry.retryable_codes;
      else retry.retryable_codes = chosenCodes.slice();
    }
    function drawCodes() {
      codeList.replaceChildren();
      for (const [code, label] of codes) {
        const field = element('input');
        field.type = 'checkbox';
        field.checked = chosenCodes.includes(code);
        field.disabled = field.checked && chosenCodes.length === 1;
        const row = element('label', 'howhow-model-checkbox');
        row.append(modelCheck(field), element('span', '', label));
        field.addEventListener('change', () => {
          chosenCodes = field.checked ? [...chosenCodes, code] : chosenCodes.filter((value) => value !== code);
          saveCodes();
          drawCodes();
          const updated = [...codeList.querySelectorAll('input')][codes.findIndex(([key]) => key === code)];
          (updated && !updated.disabled ? updated : custom).focus();
        });
        codeList.append(row);
      }
    }
    for (const code of chosenCodes) if (!standardCodes.includes(code)) codes.push([code, code]);
    function addStatusCode() {
      const code = custom.value.trim();
      if (!/^[45][0-9]{2}$/.test(code) || chosenCodes.length >= 32) {
        retryError.textContent = '请输入 400 到 599 的 HTTP 状态码，最多 32 项。';
        return;
      }
      retryError.textContent = '';
      if (!codes.some(([value]) => value === code)) codes.push([code, code]);
      if (!chosenCodes.includes(code)) chosenCodes = [...chosenCodes, code];
      saveCodes(); drawCodes(); custom.value = '';
      addCode.disabled = true;
      custom.focus();
    }
    addCode.addEventListener('click', addStatusCode);
    custom.addEventListener('input', () => { addCode.disabled = !custom.value.trim(); });
    custom.addEventListener('keydown', event => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        if (!addCode.disabled) addStatusCode();
      }
    });
    statusCodes.hidden = retry.mode === 'all';
    drawCodes();
    customBody.append(
      modelField('重试策略', select([['transient', '仅临时错误'], ['all', '所有错误']], retry.mode, (mode) => {
        retry.mode = mode; statusCodes.hidden = mode === 'all'; saveCodes();
      })),
      retryBody,
    );
    const count = modelField('最大重试次数', numberInput(retry.retries, value => { retry.retries = value; }, 0, 5));
    count.classList.add('howhow-retry-count');
    const backoff = element('details', 'howhow-model-backoff');
    backoff.open = retry.maximum_delay_ms != null || retry.jitter_percent > 0;
    const delayFields = element('div', 'howhow-retry-backoff');
    delayFields.append(
      modelField('初始延迟（毫秒）', numberInput(retry.initial_delay_ms || 100, value => { retry.initial_delay_ms = value; }, 100, 10000)),
      modelField('最大延迟（毫秒）', numberInput(retry.maximum_delay_ms ?? 10000, value => { retry.maximum_delay_ms = value; }, 100, 60000)),
      modelField('抖动比例（%）', numberInput(retry.jitter_percent, value => { retry.jitter_percent = value; }, 0, 100)),
    );
    backoff.append(element('summary', 'howhow-model-disclosure', '退避'), delayFields);
    retryBody.append(count, statusCodes, backoff);
    if (profile.has_credential) {
      const clear = element('button', 'button-button button-ghost button-sm', '移除密钥');
      clear.type = 'button';
      clear.addEventListener('click', () => {
        values.credential = '';
        credential.value = '';
        credential.placeholder = '可选';
        void detectCapacity();
      });
      form.append(clear);
    }
    const capacityHost = element('div');
    const catalogList = element('datalist');
    catalogList.id = 'howhow-provider-models';
    model.setAttribute('list', catalogList.id);
    form.append(catalogList);
    customBody.append(modelField('模型 ID', model), modelField('显示名称', name), capacityHost);
    const cap = values.capability;
    let capMode = cap ? `${'control' in cap ? cap.control : 'manual'}:${cap.kind}` : 'auto';
    const efforts = element('div', 'howhow-effort-options');
    /** @type {Map<Reasoning,string>} */
    const effortNames = new Map([
      ['off','关闭'], ['minimal','最少'], ['low','低'], ['medium','中'],
      ['high','高'], ['xhigh','极高'], ['max','最高'],
    ]);
    function drawEfforts() {
      efforts.hidden = capMode !== 'open_ai:levels';
      efforts.replaceChildren();
      const capability = values.capability;
      if (efforts.hidden || capability?.kind !== 'levels') return;
      const parameters = capability.parameters ??= {};
      for (const [level, label] of effortNames) {
        const check = element('input');
        check.type = 'checkbox';
        check.checked = capability.levels.includes(level);
        check.ariaLabel = label;
        const parameter = input(parameters[level] ?? (level === 'off' ? 'none' : level), /** @param {string} value */ (value) => {
          const normalized = value.trim();
          if (normalized && normalized !== level) parameters[level] = normalized;
          else delete parameters[level];
          parameter.value = normalized || level;
        });
        parameter.maxLength = 128;
        parameter.disabled = !check.checked || level === 'off';
        parameter.ariaLabel = `${label}档 API 参数值`;
        const row = element('label', 'howhow-effort-row');
        row.append(modelCheck(check), element('span', '', label), parameter);
        check.addEventListener('change', () => {
          capability.levels = check.checked ? [...capability.levels, level] : capability.levels.filter((item) => item !== level);
          if (!capability.levels.some((item) => item !== 'off')) {
            check.checked = true;
            capability.levels.push(level);
            return;
          }
          if (!check.checked) delete parameters[level];
          parameter.disabled = !check.checked || level === 'off';
        });
        efforts.append(row);
      }
    }
    const capabilityMode = select([
      ['auto','自动检测'], ['open_ai:levels','OpenAI reasoning_effort 档位'],
      ['chat_template:toggle','模板 enable_thinking 开关'], ['kobold:levels','KoboldCpp 思考预算'],
      ['kobold_qwen:levels','KoboldCpp Qwen 原生档位'], ['manual:unknown','不发送思考参数'],
    ], capMode, /** @param {string} value */ (value) => {
      capMode = value;
      if (value === 'auto') values.capability = null;
      else if (value === 'manual:unknown') values.capability = { kind: 'unknown' };
      else if (value === 'chat_template:toggle') {
        values.capability = { kind: 'toggle', control: 'chat_template', template_hash: 'operator' };
      } else {
        const control = value === 'open_ai:levels' ? 'open_ai'
          : value === 'kobold_qwen:levels' ? 'kobold_qwen' : 'kobold';
        values.capability = { kind: 'levels', control, template_hash: 'operator',
          levels: control === 'kobold' ? ['off','minimal','low','medium','high'] : ['off','low','medium','high'] };
      }
      values.connection.reasoning = 'default';
      drawEfforts();
    });
    drawEfforts();
    const images = element('input');
    images.type = 'checkbox';
    images.checked = values.images ?? false;
    images.addEventListener('change', () => { values.images = images.checked; });
    const imageOption = element('label', 'howhow-model-checkbox');
    imageOption.append(modelCheck(images), element('span', '', '未探测到视觉能力时允许图片'));
    customBody.append(modelField('思考能力', capabilityMode), efforts, imageOption);
    const actions = element('div', 'howhow-provider-actions');
    const saveButton = element('button', 'button-button button-primary button-md', '保存连接');
    saveButton.type = 'submit';
    const cancel = element('button', 'button-button button-outline button-md', '取消');
    cancel.type = 'button';
    cancel.addEventListener('click', draw);
    actions.append(cancel, saveButton);
    form.append(customSettings, error, actions);
    form.addEventListener('invalid', event => {
      if (event.target instanceof Node && customBody.contains(event.target)) customSettings.open = true;
      if (event.target instanceof Node && backoff.contains(event.target)) backoff.open = true;
    }, true);
    const sameModel = () => values.connection.base_url === profile.connection.base_url && values.connection.model === profile.connection.model;
    let detection = 0;
    /** @type {Pick<Model,'context_capacity'> | undefined} */
  let selectedModel;
    async function detectCapacity() {
      const own = ++detection;
      const {base_url, model} = values.connection;
      selectedModel = undefined;
      renderModelCapacity(capacityHost);
      error.textContent = '';
      saveButton.disabled = true;
      if (!base_url.trim() || !model.trim()) return;
      try {
        const catalog = await request(wire.catalog, '/api/models', {method:'POST', body:{
          base_url, profile_id: profile.credential_source ?? profile.id, credential: values.credential,
          credential_env: values.credential_env ?? '', protocol: values.connection.protocol,
        }});
        if (own !== detection || !form.isConnected) return;
        catalogList.replaceChildren(...catalog.data.map(item => new Option(item.name ?? item.id, item.id)));
        selectedModel = catalog.data.find(item => item.id === model);
        if (!selectedModel) throw new Error('服务未列出所选模型');
        renderModelCapacity(capacityHost, selectedModel, sameModel() ? profile.connection.context_capacity : 0);
      } catch (failure) {
        if (own !== detection || !form.isConnected) return;
        if (sameModel() && profile.connection.context_capacity) {
          selectedModel = {context_capacity: profile.connection.context_capacity_detected ? profile.connection.context_capacity : null};
          renderModelCapacity(capacityHost, selectedModel, profile.connection.context_capacity);
        }
        error.textContent = errorMessage(failure);
      } finally {
        if (own === detection) saveButton.disabled = !selectedModel;
      }
    }
    endpoint.addEventListener('change', detectCapacity);
    model.addEventListener('change', detectCapacity);
    form.addEventListener('submit', async event => {
      event.preventDefault();
      if (saveButton.disabled || !selectedModel) return;
      saveButton.disabled = true;
      const old = structuredClone(current);
      try {
        const capacity = selectedModel.context_capacity || Number(requiredElement('[name=context_capacity]', HTMLInputElement, form).value);
        const saved = {...values, connection:{
          ...values.connection,
          base_url: values.connection.base_url,
          model: values.connection.model,
          reasoning: values.connection.reasoning ?? 'default',
          context_capacity: capacity,
          context_capacity_detected: Boolean(selectedModel.context_capacity),
        }};
        const existing = current.profiles.findIndex(row => row.id === saved.id);
        if (existing < 0) current.profiles.push(saved);
        else current.profiles[existing] = saved;
        await save();
        draw();
      } catch (failure) {
        Object.assign(current, old);
        error.textContent = errorMessage(failure);
      } finally {
        saveButton.disabled = false;
      }
    });
    list.replaceChildren(form);
    void detectCapacity();
  }
  /** @param {string} label @param {() => unknown} run */
  function action(label, run, className = 'button-button button-ghost button-sm') {
    const button = element('button', className, label);
    button.type = 'button';
    button.addEventListener('click', async () => {
      button.disabled = true;
      try { await run(); }
      catch (error) { message.textContent = errorMessage(error); message.hidden = false; }
      finally { button.disabled = false; }
    });
    return button;
  }
  /** @param {EditableProfile[]} profiles */
  async function changeProfiles(profiles) {
    const previous = current.profiles;
    current.profiles = profiles;
    try { await save(); draw(); }
    catch (error) { current.profiles = previous; throw error; }
  }
  /** @type {{trigger:HTMLButtonElement,close:()=>void} | undefined} */
  let openProvider;
  /** @param {HTMLElement} heading @param {HTMLElement} catalog @param {HTMLButtonElement} trigger @param {string} name @param {string} endpoint @param {boolean} configured */
  function editProvider(heading, catalog, trigger, name, endpoint, configured) {
    openProvider?.close();
    const form = element('form', 'howhow-provider-editor');
    const title = element('input', 'field-input');
    title.value = name;
    title.maxLength = 100;
    title.required = true;
    title.ariaLabel = '供应商名称';
    const credential = element('input', 'field-input');
    credential.type = 'password';
    credential.autocomplete = 'new-password';
    credential.ariaLabel = '供应商 API 密钥';
    credential.placeholder = configured ? '保留已保存的密钥' : '可选';
    const clear = element('input');
    clear.type = 'checkbox';
    const clearControl = element('label', 'howhow-model-checkbox');
    clearControl.append(modelCheck(clear), element('span', '', '移除所有模型的密钥'));
    clearControl.hidden = !configured;
    const actions = element('div', 'howhow-provider-actions');
    const cancel = element('button', 'button-button button-outline button-md', '取消');
    cancel.type = 'button';
    const apply = element('button', 'button-button button-primary button-md', '保存');
    apply.type = 'submit';
    const error = element('p', 'dialog-error');
    error.role = 'alert';
    error.hidden = true;
    actions.append(cancel, apply);
    form.append(modelField('供应商名称', title), modelField('更新所有模型的密钥', credential), clearControl, error, actions);
    trigger.setAttribute('aria-expanded', 'true');
    catalog.hidden = false;
    const dismiss = () => {
      form.remove();
      catalog.hidden = true;
      trigger.setAttribute('aria-expanded', 'false');
      openProvider = undefined;
    };
    openProvider = { trigger, close: dismiss };
    cancel.addEventListener('click', () => { dismiss(); focusWithoutRing(trigger); });
    form.addEventListener('submit', async event => {
      event.preventDefault();
      if (apply.disabled) return;
      apply.disabled = cancel.disabled = true;
      error.hidden = true;
      const key = clear.checked ? '' : credential.value || undefined;
      try {
        await changeProfiles(current.profiles.map(profile => profile.connection.base_url === endpoint
          ? { ...profile, provider_name: title.value.trim(), ...(key === undefined ? {} : {credential: key}) }
          : profile));
        focusWithoutRing([...list.querySelectorAll('[data-provider-editor]')]
          .filter(button => button instanceof HTMLElement).find(button => button.dataset.providerEditor === endpoint));
      } catch (failure) {
        error.textContent = errorMessage(failure);
        error.hidden = false;
      } finally {
        apply.disabled = cancel.disabled = false;
      }
    });
    heading.after(form);
    focusWithoutRing(title);
  }
  function draw() {
    openProvider?.close();
    message.hidden = true;
    list.replaceChildren();
    const providers = Map.groupBy(current.profiles, profile => profile.connection.base_url);
    for (const [endpoint, models] of providers) {
      const first = models[0];
      if (!first) continue;
      const group = element('section', 'howhow-provider-card');
      const heading = element('header', 'howhow-provider-heading');
      const identity = element('div', 'howhow-provider-identity');
      const name = first.provider_name || new URL(endpoint).host;
      identity.append(element('h3', 'howhow-provider-name', name));
      const configured = models.some(profile => profile.has_credential);
      if (configured) {
        const dot = element('span', 'howhow-provider-credential');
        dot.role = 'img';
        dot.ariaLabel = 'API 密钥已配置';
        tip(dot, dot.ariaLabel);
        identity.append(dot);
      }
      const editButton = action('编辑', () => {
        if (openProvider?.trigger === editButton) openProvider.close();
        else editProvider(heading, catalog, editButton, name, endpoint, configured);
      }, 'button-button button-outline button-md');
      editButton.ariaLabel = '供应商设置';
      editButton.dataset.providerEditor = endpoint;
      editButton.setAttribute('aria-expanded', 'false');
      const removeProvider = action('移除', () => formDialog('移除提供商', form => {
        form.append(element('p', '', `移除 ${name} 及它的 ${models.length} 个模型？`));
      }, () => changeProfiles(current.profiles.filter(profile => profile.connection.base_url !== endpoint)), '移除'),
      'button-button button-ghost button-md howhow-provider-remove');
      removeProvider.ariaLabel = `移除提供商 ${name}`;
      const providerActions = element('div', 'howhow-provider-actions');
      providerActions.append(editButton, removeProvider);
      heading.append(identity, providerActions);
      const catalog = element('div', 'howhow-provider-models');
      catalog.ariaLabel = '模型列表';
      catalog.hidden = true;
      for (const profile of models) {
        const row = element('div', 'font-row');
        const text = element('div', 'font-rowText');
        text.append(element('div', 'font-title', profile.name), element('div', 'font-desc', profile.connection.model));
        const actions = element('div', 'font-control');
        const use = action('用于此对话', async () => {
          const session = getSession();
          if (session) onSession(await request(wire.session, '/api/sessions/' + session.id + '/profile', {method:'PUT',body:{id:profile.id}}));
        });
        actions.append(use, action('编辑', () => edit(profile)),
          action('移除', () => changeProfiles(current.profiles.filter(model => model.id !== profile.id))));
        row.append(text, actions);
        catalog.append(row);
      }
      const parent = models.find(model => model.has_credential) ?? first;
      catalog.prepend(element('div', 'font-desc', endpoint));
      catalog.append(action('添加模型', () => edit({
        id: crypto.randomUUID(), name: '', ...(first.provider_name === undefined ? {} : {provider_name:first.provider_name}),
        connection: { ...first.connection, model: '', reasoning: 'default' },
        has_credential: parent.has_credential === true, credential_source: parent.id,
      })));
      group.append(heading, catalog);
      list.append(group);
    }
    const add = action('添加模型提供商', () => edit({
      id: crypto.randomUUID(), name: '本地模型',
      connection: getConnection() ?? { base_url: 'http://127.0.0.1:5001/v1', model: '' },
    }), 'button-button button-outline button-md howhow-provider-add');
    const restore = action('此对话使用默认连接', async () => {
      const session = getSession();
      if (session) onSession(await request(wire.session, '/api/sessions/' + session.id + '/profile', {method:'PUT',body:{id:null}}));
    });
    add.prepend(icon('plus-outline', 16));
    const connectionButton = action('当前连接与自动检测', () => { close(); openConnection(); });
    const footer = element('div', 'howhow-provider-actions howhow-provider-footer');
    footer.append(connectionButton, restore);
    list.append(add, footer);
  }
  draw();
}
