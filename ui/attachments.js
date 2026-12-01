/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Attachment} Attachment */
/** @typedef {{ id: string, sessionId: string, name: string, blob: Blob,
 * state: 'pending' | 'uploading' | 'uploaded' | 'failed' | 'removed', meta?: Attachment, error?: string }} Upload */
/** @param {unknown} value @returns {value is Blob} */
const blobValue = value => value instanceof Blob;
const uploadFields = shape({ id: string, sessionId: string, name: string, blob: blobValue,
  state: choice('pending', 'uploading', 'uploaded', 'failed', 'removed') });
/** @param {Upload} record */
const removed = record => record.state === 'removed';
import { array, choice, errorMessage, shape, storedValue, string } from './validation.js';
import * as wire from './contracts.js';
import {element,icon, requiredElement } from './dom.js';
import {request,requestResource} from './api.js';
import {tip} from './popups.js';
import {documentText} from './document-renderers.js';

/** @type {Promise<IDBDatabase> | undefined} */
let database;
function openUploadDatabase() {
  /** @type {Promise<IDBDatabase>} */
  const opened = new Promise((resolve, reject) => {
    const request = indexedDB.open('howhow.attachments', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('uploads', { keyPath: 'id' });
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return opened;
}

function db() {
  return database ??= openUploadDatabase();
}
/** @param {'getAll' | 'put' | 'delete'} method @param {Upload | string} [value] @returns {Promise<unknown>} */
async function stored(method, value) {
  const database = await db();
  /** @type {Promise<unknown>} */
  const finished = new Promise((resolve, reject) => {
    const transaction = database.transaction('uploads', method === 'getAll' ? 'readonly' : 'readwrite');
    const store = transaction.objectStore('uploads');
    const result = method === 'getAll' ? store.getAll() : method === 'put' ? store.put(value)
      : typeof value === 'string' ? store.delete(value) : undefined;
    /** @type {unknown} */ let data;
    if (result) result.onsuccess = () => { data = result.result; };
    transaction.oncomplete = () => resolve(data);
    transaction.onerror = () => reject(transaction.error);
    transaction.onabort = () => reject(transaction.error);
  });
  return finished;
}
/** @param {string} id */
const draftKey=id=>`howhow.attachments.${id}`;
/** @param {string} id */
function draft(id) { return storedValue(localStorage.getItem(draftKey(id)), array(string)) ?? []; }
/** @param {Blob} blob @returns {Promise<string>} */
function base64(blob){return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload = () => {
      const encoded = typeof reader.result === 'string' ? reader.result.split(',')[1] : undefined;
      if (encoded === undefined) reject(new Error('附件无法读取。'));
      else resolve(encoded);
    };reader.onerror=()=>reject(reader.error);reader.readAsDataURL(blob);});}

/** @param {{getSession: () => Session | null, notify: (text: string) => void, changed: () => void}} options */
export function createAttachments({getSession,notify,changed}){
  /** @type {Map<string, Upload>} */ const uploads = new Map([]);
  /** @type {string | null | undefined} */ let session;
  /** @type {Session | null | undefined} */ let snapshot;
  const rail=element('div','howhow-attachment-rail');rail.ariaLabel='待发送附件';requiredElement('.input-card').prepend(rail);
  const input=element('input');input.type='file';input.multiple=true;input.hidden=true;requiredElement('.input-tools').append(input);
  /** @param {string} id @param {string[]} ids */
  function persist(id,ids){localStorage.setItem(draftKey(id),JSON.stringify([...new Set(ids)]));}
  function draw(){rail.replaceChildren();if(!session){rail.hidden=true;return;}const ids=draft(session);const records=ids.map(id=>snapshot?.experience?.attachments?.find(file=>file.id===id)).filter(record => record !== undefined);
    for(const record of [...records,...[...uploads.values()].filter(file=>file.sessionId===session&&!['removed','uploaded'].includes(file.state))]){
      const card = element('div', 'howhow-attachment-card');
      const mime = 'blob' in record ? record.blob.type : record.mime;
      card.dataset.attachmentId = record.id;
      card.append(icon(mime.startsWith('image/') ? 'image-outline' : 'file-outline', 18), element('span', 'howhow-attachment-name', record.name));
      const status = 'blob' in record && record.state === 'uploading' ? '正在上传'
        : 'blob' in record && record.state === 'failed' ? record.error
        : `${Math.ceil(('blob' in record ? record.blob.size : record.bytes) / 1024)} KiB`;
      card.append(element('span', 'detail-metadata', status));
      if('blob' in record && record.state==='failed'){const retry=element('button','quiet','重试');retry.type='button';retry.addEventListener('click',()=>{void upload(record);});card.append(retry);}
      const remove=element('button','card-action');remove.type='button';remove.ariaLabel='移除附件';tip(remove,'移除附件');remove.append(icon('close-outline',12));remove.addEventListener('click',()=>{if (!session) return; persist(session,draft(session).filter(id=>id!==record.id));const local=uploads.get(record.id);if(local){local.state='removed';void stored('delete',local.id).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)));}draw();changed();});card.append(remove);rail.append(card);
    }rail.hidden=!rail.childElementCount;changed();
  }
  /** @param {Upload} record */
  async function upload(record){if(record.state==='uploading'||record.state==='removed')return;record.state='uploading';draw();
    try{const extracted=/\.(pdf|xlsx?|ods|csv|tsv)$/i.test(record.name)?await documentText(record.blob,record.name):'';
      const data=await request(wire.attachment, `/api/sessions/${record.sessionId}/attachments`,{method:'POST',body:{id:record.id,name:record.name,data:await base64(record.blob),extracted_text:extracted}});
      if(removed(record))return;persist(record.sessionId,[...draft(record.sessionId),data.id]);record.state='uploaded';record.meta=data;
      if(snapshot && session===record.sessionId){snapshot={...snapshot,experience:{...snapshot.experience,attachments:[...(snapshot.experience?.attachments??[]).filter(file=>file.id!==data.id),data]}};}
      await stored('delete',record.id);draw();
    }catch(error){if (removed(record)) return; record.state='failed';record.error=errorMessage(error);draw();}
  }
  /** @param {File[]} files */
  async function add(files){const own=getSession()?.id;if(!own)return;
    for(const file of files){if(file.size>8*1024*1024){notify(`“${file.name}”超过 8 MiB。`);continue;}if(draft(own).length+[...uploads.values()].filter(row=>row.sessionId===own&&!['uploaded','removed'].includes(row.state)).length>=16){notify('每条消息最多 16 个附件。');break;}
      /** @type {Upload} */
      const record={id:crypto.randomUUID(),sessionId:own,name:file.name,blob:file,state:'pending'};uploads.set(record.id,record);try{await stored('put',record);void upload(record);}catch(error){record.state='failed';record.error=`附件缓存失败：${errorMessage(error)}`;draw();}
    }
  }
  input.addEventListener('change',()=>{void add([...(input.files ?? [])]);input.value='';});
  const card=requiredElement('.input-card');let depth=0;const drop=element('div','howhow-attachment-drop','拖放文件或图片到此处');drop.hidden=true;card.append(drop);
  card.addEventListener('dragenter',event=>{if(!event.dataTransfer?.types.includes('Files'))return;event.preventDefault();depth++;drop.hidden=false;});card.addEventListener('dragover',event=>{if(event.dataTransfer?.types.includes('Files'))event.preventDefault();});card.addEventListener('dragleave',()=>{depth=Math.max(0,depth-1);if(!depth)drop.hidden=true;});card.addEventListener('drop',event=>{depth=0;drop.hidden=true;if(event.dataTransfer?.files.length){event.preventDefault();void add([...event.dataTransfer.files]);}});
  requiredElement('#draft').addEventListener('paste',event=>{const images=[...(event.clipboardData?.items ?? [])].filter(item=>item.kind==='file').map(item=>item.getAsFile()).filter(file => file !== null);if(images.length){event.preventDefault();event.stopImmediatePropagation();void add(images);}},true);
  void stored('getAll').then(rows => {
    if (!array(uploadFields)(rows)) throw new Error('附件缓存格式无效。');
    for (const row of rows) {
      row.state = 'pending';
      uploads.set(row.id, row);
      void upload(row);
    }
  }).catch(/** @param {unknown} error */ (error)=>notify(`附件缓存不可用：${errorMessage(error)}`));
  return {pickFiles:()=>input.click(),ids:()=>session?draft(session):[],ready:()=>![...uploads.values()].some(file=>file.sessionId===session&&!['uploaded','removed'].includes(file.state)),
    close(){session=null;snapshot=null;draw();},
    /** @param {Session} next */
    update(next){session=next.id;snapshot=next;for(const row of uploads.values())if(row.meta&&row.sessionId===session&&!snapshot.experience?.attachments?.some(file=>file.id===row.id))snapshot={...snapshot,experience:{...snapshot.experience,attachments:[...(snapshot.experience?.attachments??[]),row.meta]}};draw();},
    /** @param {string} id @param {string[]} ids */
    accepted(id,ids){persist(id,draft(id).filter(value=>!ids.includes(value)));for(const key of ids)uploads.delete(key);if(session===id)draw();},
    /** @param {string} id @param {string} message */
    async restore(id,message){const data=await request(wire.session, `/api/sessions/${id}`);persist(id,[...draft(id),...(data.experience?.message_attachments?.[message]??[])]);if(session===id){snapshot=data;draw();}},add,
  };
}

/** @type {Map<string, string>} */
const previews=new Map([]);
/** @param {HTMLElement} host @param {{id:string,experience:Pick<Session['experience'],'attachments'|'message_attachments'>}} snapshot @param {string} messageId @param {boolean} [lightbox] */
export function renderMessageAttachments(host,snapshot,messageId,lightbox=false){
  const ids=snapshot.experience?.message_attachments?.[messageId]??[];const signature=JSON.stringify(ids);if(host.dataset.attachments===signature)return;host.dataset.attachments=signature;host.replaceChildren();
  for(const id of ids){const file=snapshot.experience.attachments.find(file=>file.id===id);if(!file)continue;const button=element('button','howhow-attachment-card',file.name);button.type='button';button.ariaLabel=`查看附件 ${file.name}`;
    const load = async () => {
      const existing = previews.get(id);
      if (existing) return existing;
      const response = await requestResource(`/api/sessions/${snapshot.id}/attachments/${id}`);
      const url = URL.createObjectURL(await response.blob());
      const previous = previews.get(id);
      if (previous) URL.revokeObjectURL(previous);
      previews.set(id, url);
      if (previews.size > 64) {
        const oldest = previews.entries().next();
        if (!oldest.done) {
          URL.revokeObjectURL(oldest.value[1]);
          previews.delete(oldest.value[0]);
        }
      }
      return url;
    };
    if(file.mime.startsWith('image/')){const image=element('img','howhow-message-image');image.alt=file.name;button.replaceChildren(image);void load().then(url=>{image.src=url;}).catch(()=>{image.alt=`图片加载失败：${file.name}`;});}
    button.addEventListener('click',async()=>{try{const url=await load();
      if(lightbox && file.mime.startsWith('image/')){
        const box=element('dialog','howhow-trace-lightbox');
        box.ariaLabel=file.name;
        const close=element('button','quiet','关闭预览');
        close.type='button';
        const full=element('img');full.src=url;full.alt=file.name;
        close.addEventListener('click',()=>box.close());
        box.addEventListener('click',event=>{if(event.target===box)box.close();});
        box.addEventListener('close',()=>{box.remove();button.focus({preventScroll:true});},{once:true});
        box.append(close,full);document.body.append(box);box.showModal();
      } else {const link=element('a');link.href=url;link.download=file.name;link.click();}}catch(error){button.textContent=`${file.name} · ${errorMessage(error)}`;}});host.append(button);
  }
}
