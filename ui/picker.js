import { delay, storedValue } from './validation.js';
import * as wire from './contracts.js';
import { request } from './api.js';

const key='howhow.picker';
/** @param {'directory' | 'file'} kind @param {{id: string} | null | undefined} session */
export async function pick(kind, session, initial = '') {
  let operation = pendingPicker();
  if(operation && (operation.kind!==kind || operation.session_id!==(session?.id??null)))throw new Error('已有文件选择尚未结束，请返回原对话完成或取消。');
  if(!operation) {
    operation={id:crypto.randomUUID(),kind,session_id:session?.id??null,initial};localStorage.setItem(key,JSON.stringify(operation));
  }
  let result=await request(wire.pickerResult, '/api/pickers',{method:'POST',body:operation});
  while(result.kind==='selecting') {await delay(250);result=await request(wire.pickerResult, `/api/pickers/${operation.id}`);}
  localStorage.removeItem(key);
  if(result.kind==='failed')throw new Error(result.message);
  return result.kind==='selected'?result.path:null;
}
export function pendingPicker() {
  return storedValue(localStorage.getItem(key), wire.pickerOperation) ?? null;
}
