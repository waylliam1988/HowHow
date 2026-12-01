import * as wire from './contracts.js';
import { request, requestResource } from './api.js';
import { element } from './dom.js';
import { errorMessage } from './validation.js';

/** @param {import('../types/contracts.js').Session} session
 * @param {ReturnType<typeof import('./notices.js').createNotices>} notify
 * @returns {import('./popups.js').MenuItem[]}
 */
export function sessionExportActions(session, notify) {
  return [
    { label: '复制会话为 Markdown', icon: 'copy-outline', async run() {
      try {
        const complete = await request(wire.session, `/api/sessions/${session.id}`);
        const messages = complete.messages.flatMap(message => {
          if (message.delivery && message.delivery.kind !== 'included') return [];
          const blocks = message.blocks.flatMap(block => {
            if (block.kind === 'text' && block.text.trim()) return [block.text];
            if (block.kind === 'reasoning' && block.text.trim()) {
              return ['### 思考\n\n' + block.text.split('\n').map(line => `> ${line}`).join('\n')];
            }
            if (block.kind === 'tool') {
              const data = JSON.stringify({ arguments: block.arguments, result: block.result, state: block.state }, null, 2);
              return [`### 工具 · ${block.name.replace(/\s+/g, ' ')}\n\n\`\`\`json\n${data}\n\`\`\``];
            }
            return [];
          });
          const label = { user: '用户', assistant: '助手', summary: '上下文摘要' }[message.role];
          return blocks.length ? [`## ${label}\n\n${blocks.join('\n\n')}`] : [];
        });
        await navigator.clipboard.writeText([`# ${session.title.replace(/\s+/g, ' ')}`, ...messages].join('\n\n') + '\n');
        notify('会话已复制为 Markdown', { tone: 'success', persistent: false });
      } catch (error) { notify(errorMessage(error)); }
    } },
    { label: '下载会话日志', icon: 'download-outline', async run() {
      try {
        const response = await requestResource(`/api/sessions/${session.id}/export`);
        const url = URL.createObjectURL(await response.blob());
        const link = element('a');
        link.href = url;
        link.download = `howhow-${session.id}.zip`;
        link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
      } catch (error) { notify(errorMessage(error)); }
    } },
  ];
}
