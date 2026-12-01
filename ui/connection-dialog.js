/** @typedef {import('../types/contracts.js').Connection} Connection */
/** @typedef {import('../types/contracts.js').Model} Model */
/** @typedef {{getConnection:()=>Connection|null, onConnected:(result:import('./validation.js').Checked<typeof wire.connectionResult>)=>void, focusComposer:()=>void}} ConnectionDialogOptions */
import * as wire from './contracts.js';
import { request, httpCode } from './api.js';
import { element, requiredElement } from './dom.js';
import { decorateDialog, showError } from './dialogs.js';
import { renderModelCapacity } from './settings-models.js';

/** @param {ConnectionDialogOptions} options */
export function createConnectionDialog({getConnection, onConnected, focusComposer}) {
  const connectionDialog = requiredElement('#connection-dialog', HTMLDialogElement);
  const connectionForm = requiredElement('#connection-form', HTMLFormElement);
  let modelDiscovery = 0;
  /** @type {Model[]} */
  let discoveredModels = [];
  /** @type {string | undefined} */
  let discoveredUrl;
  const capacityHost = requiredElement('[data-model-capacity]', HTMLElement, connectionForm);
  const connectButton = requiredElement('button[type=submit]', HTMLButtonElement, connectionForm);
  const modelSelect = requiredElement('[name=model]', HTMLSelectElement, connectionForm);
  const baseUrlInput = requiredElement('[name=base_url]', HTMLInputElement, connectionForm);
  const connectionProblem = requiredElement('.dialog-error', HTMLElement, connectionForm);
  function capacityField() {
    const field = connectionForm.elements.namedItem('context_capacity');
    return field instanceof HTMLInputElement ? field : undefined;
  }
  function fillModelMetadata() {
    const connection = getConnection();
    const model = discoveredModels.find(item => item.id === modelSelect.value);
    const sameConnection = model && connection?.model === model.id && connection.base_url === discoveredUrl;
    renderModelCapacity(capacityHost, model, sameConnection ? connection?.context_capacity : 0);
    connectButton.disabled = !model;
  }
  modelSelect.addEventListener('change', fillModelMetadata);
  baseUrlInput.addEventListener('input', () => {
    if (baseUrlInput.value === discoveredUrl) return;
    modelDiscovery++;
    discoveredModels = [];
    fillModelMetadata();
  });
  async function loadModels(detect=false) {
    const own=++modelDiscovery;const baseUrl=baseUrlInput.value;
    const manualCapacity = capacityField()?.value;
    const previousModel = modelSelect.value;
    connectButton.disabled = true;
    /** @type {{base_url:string,data:Model[]}} */
    let response;
    try { response = await request(wire.catalog, '/api/models', { method: 'POST', body: { base_url: detect?'':baseUrl } }); }
    catch(error){if(own===modelDiscovery&&connectionDialog.open&&baseUrl===baseUrlInput.value)throw error;return;}
    if(own!==modelDiscovery||!connectionDialog.open||baseUrl!==baseUrlInput.value)return;
    connectionProblem.textContent='';
    if(response.base_url)baseUrlInput.value=response.base_url;
    discoveredUrl = baseUrlInput.value;
    discoveredModels=response.data;
    const select = modelSelect;
    select.replaceChildren(...response.data.map(model => { const option = element('option', '', model.name); option.value = model.id; option.title=model.id; return option; }));
    const preferred = previousModel || getConnection()?.model;
    if (preferred && response.data.some(model => model.id === preferred)) select.value = preferred;
    fillModelMetadata();
    const field = capacityField();
    if (manualCapacity && previousModel === select.value && baseUrl === discoveredUrl && field) field.value = manualCapacity;
  }
  connectionDialog.addEventListener('close',()=>{modelDiscovery++;});
  function openConnection() {
    const connection = getConnection();
    discoveredModels = [];
    fillModelMetadata();
    connectionProblem.textContent='';
    if (connection) {
      baseUrlInput.value = connection.base_url;
      modelSelect.value = connection.model;
    }
    connectionDialog.showModal(); void loadModels(!connection).catch(/** @param {unknown} error */ (error) => showError(connectionProblem, error));
  }
  requiredElement('#load-models', HTMLButtonElement).addEventListener('click', () => { void loadModels().catch(/** @param {unknown} error */ (error) => showError(connectionProblem, error)); });
  requiredElement('#detect-models', HTMLButtonElement).addEventListener('click',()=>{void loadModels(true).catch(/** @param {unknown} error */ (error)=>showError(connectionProblem,error));});
  connectionForm.addEventListener('submit', async event => {
    event.preventDefault();
    if (connectButton.disabled) return;
    connectButton.disabled = true;
    const capacity = capacityField()?.value;
    const values = {base_url:baseUrlInput.value,model:modelSelect.value,...(capacity ? {context_capacity:Number(capacity)} : {})};
    try {
      const result = await request(wire.connectionResult, '/api/connection', { method: 'PUT', body: values });
      onConnected(result);
      connectionDialog.close(); focusComposer();
    } catch (error) {
      if (httpCode(error) === 'ContextCapacityRequired') {
        renderModelCapacity(capacityHost, { context_capacity: null });
      }
      showError(connectionProblem, error);
    }
    finally { connectButton.disabled = false; }
  });
  decorateDialog(connectionDialog);
  return openConnection;
}
