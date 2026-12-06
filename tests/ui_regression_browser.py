"""HowHow UI regressions in Edge against a disposable Rust service."""
import json
from urllib.error import HTTPError
from playwright.sync_api import expect, sync_playwright
from mutation_acceptance import EditModel, MutationFixture


class ReviewModel(EditModel):
    final_text = EditModel.final_text + '\n\n代码位于 `sample.py#L2`，结果在 `created.txt`。`delete.txt` 已移除，`unknown.txt` 未改动。'


def selection_toolbar(page):
    page.evaluate('''() => {
      const clip=document.createElement('div');clip.className='output-page';clip.id='selection-fixture';
      clip.style.cssText='position:fixed;top:180px;left:0;width:300px;height:96px;overflow:auto;z-index:1040';
      const source=document.createElement('div');source.dataset.textInteractionSource='';
      source.innerHTML='<div>已滚出视口的首行</div><div style="margin-left:120px">引用示例。</div><div style="height:120px"></div>';
      clip.append(source);document.body.append(clip);clip.scrollTop=32;
      const range=new Range();range.setStart(source.firstChild.firstChild,0);
      range.setEnd(source.children[1].firstChild,4);getSelection().removeAllRanges();getSelection().addRange(range);
      source.dispatchEvent(new PointerEvent('pointerup',{bubbles:true}));
    }''')
    bar = page.get_by_role('toolbar', name='所选文本')
    bar.wait_for()
    assert bar.get_by_role('button', name='复制', exact=True).count() == 1
    assert bar.get_by_role('button', name='引用', exact=True).count() == 1
    theme = page.evaluate("async()=> (await import('/theme.js')).preference()")
    try:
        for name, expected in [('light', 'rgb(255, 255, 255)'), ('dark', 'rgb(44, 44, 46)')]:
            page.evaluate("async theme=> (await import('/theme.js')).setTheme(theme)", name)
            assert bar.evaluate('''(node, fill) => {
              const style=getComputedStyle(node);
              return style.backgroundColor===fill&&parseFloat(style.borderRadius)>=node.offsetHeight/2&&
                parseFloat(style.borderTopWidth)>0&&style.borderTopStyle==='solid';
            }''', expected), name
        assert bar.evaluate('''node => {
          const clip=document.querySelector('#selection-fixture').getBoundingClientRect();
          const [first, ...rest]=getSelection().getRangeAt(0).getClientRects();
          const visible=rest.find(rect=>rect.bottom>clip.top&&rect.top<clip.bottom&&rect.width>0);
          const box=node.getBoundingClientRect();
          return first.bottom<=clip.top&&visible&&Math.abs(box.left+box.width/2-(visible.left+visible.width/2))<1;
        }''')
        page.evaluate('''() => {
          const clip=document.querySelector('#selection-fixture');clip.style.left='auto';clip.style.right='0';
          const row=clip.firstChild.children[1];row.style.marginLeft='0';row.style.textAlign='right';
          window.dispatchEvent(new Event('resize'));
        }''')
        assert bar.evaluate('node=>Math.abs(node.getBoundingClientRect().right-(innerWidth-8))<1')
        page.keyboard.press('Escape')
        bar.wait_for(state='detached')
    finally:
        page.evaluate('''async theme => {
          getSelection().removeAllRanges();document.querySelector('#selection-fixture').remove();
          (await import('/theme.js')).setTheme(theme);
        }''', theme)


def main():
    f = MutationFixture(port=47847, model_handler=ReviewModel)
    checks = []
    try:
        long_file = ''.join(f'// line {i}: ' + 'x' * 65 + '\n' for i in range(1, 1201))
        (f.project / 'long.rs').write_text(long_file, encoding='utf-8')
        (f.project / 'wide.txt').write_text(('x' * 3500 + '\n') * 50, encoding='utf-8')
        markdown = f.project / 'preview.md'
        markdown_text = '# 预览标题\n\n一段 **粗体**。\n\n- 列表项\n\n```text\n保留围栏代码\n```\n'
        markdown.write_text(markdown_text, encoding='utf-8')
        before = f.client.snapshot(f.sid)['read_references']
        preview = f.client.call(f'/api/sessions/{f.sid}/file', {'path': 'long.rs', 'line': 900})
        assert preview['range']['start_line'] == 900 and preview['content'].startswith('// line 900:')
        assert 'read_reference' not in preview and 'instructions' not in preview
        assert f.client.snapshot(f.sid)['read_references'] == before
        for request in [{'path': 'long.rs', 'line': 0}, {'path': '../outside', 'line': 1},
                        {'path': 'long.rs', 'line': -1}, {'path': 'long.rs', 'line': 1, 'offset': 500}]:
            try:
                f.client.call(f'/api/sessions/{f.sid}/file', request)
                raise AssertionError(f'accepted invalid preview: {request}')
            except HTTPError as error:
                assert error.code in (422, 400)
        checks.append('只读按行预览直达 900 行；拒绝混合单位、无效行号和越界路径，不注册模型编辑引用')
        with sync_playwright() as p:
            browser = p.chromium.launch(channel='msedge', headless=True)
            context = browser.new_context(viewport={'width': 1440, 'height': 1000}, reduced_motion='reduce')
            context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
            page = context.new_page()
            errors = []
            failed_assets = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.on('response', lambda response: failed_assets.append(response.url) if '/assets/' in response.url and response.status >= 400 else None)
            page.goto(f.client.url)
            page.wait_for_selector('#draft[contenteditable=true]')
            f.start()
            process_tool = page.locator('.row-root[data-tool="read_file"]').first
            expect(process_tool).to_be_visible()
            snapshot = f.finish()
            process = page.locator('[data-turn-process]')
            reasoning = page.locator('.reasoning-root').first
            answer = page.get_by_text('文件工具已完成；请检查真实 diff。', exact=True)
            expect(process).to_have_attribute('aria-expanded', 'false')
            expect(reasoning).to_be_hidden()
            expect(process_tool).to_be_hidden()
            expect(answer).to_be_visible()
            process.click()
            expect(process).to_have_attribute('aria-expanded', 'true')
            expect(reasoning).to_be_visible()
            expect(process_tool).to_be_visible()
            expect(answer).to_be_visible()
            checks.append('正常完成立即收起思考与工具过程；可手动展开，最终回答持续可见')
            page.locator('#draft').fill('原草稿\n继续保留')
            page.evaluate('''async () => {
              const {parseFileLink, projectRelativePath}=await import('/file-links.js');
              const test=(value,label)=>{if(!value)throw new Error(label)};
              for(const href of ['src/a.rs#L92','src/a.rs:92:5','src/a.rs#L92-L92']) {
                const file=parseFileLink(href);test(file.line===92&&!Object.hasOwn(file,'endLine'),href);
              }
              for(const href of ['src/a.rs:92-110','src/a.rs#L92-L110','D:/work/a.rs:92-110']) {
                const file=parseFileLink(href);test(file.line===92&&file.endLine===110,href);
              }
              for(const href of ['src/a.rs:92-90','src/a.rs#L92-L9007199254740992']) {
                const file=parseFileLink(href);test(file.path==='src/a.rs'&&file.line===undefined,href);
              }
              test(parseFileLink('D:/work/a.rs:92').path==='D:/work/a.rs','drive suffix');
              test(parseFileLink('src/a%20b.rs:92').path==='src/a b.rs','decode suffix');
              test(parseFileLink('a.rs#L0').line===undefined,'invalid range');
              for(const href of ['https://example.com','javascript:alert(1)','#anchor','a?query','bad%ZZ']) test(!parseFileLink(href),href);
              test(projectRelativePath('d:/WORK/src/a.rs','D:/work')==='src/a.rs','case boundary');
              test(projectRelativePath('src/../a.rs','D:/work')==='a.rs','relative');
              for(const path of ['../a.rs','D:/work-other/a.rs','C:/outside']) {
                let rejected=false;try{projectRelativePath(path,'D:/work')}catch{rejected=true}test(rejected,path);
              }
            }''')
            checks.append('真实 ES Modules 验证文件链接语法、行列后缀、URI 解码、Windows 大小写与项目边界')
            page.evaluate('''async () => {
              const {renderMarkdown}=await import('/markdown.js');
              window.markdownHost=document.createElement('div');markdownHost.className='summary-body';
              markdownHost.style.cssText='position:fixed;top:60px;left:290px;right:40px;max-height:600px;overflow:auto;z-index:900;background:var(--howhow-bg-base)';document.body.append(markdownHost);
              window.markdownSource='Stable paragraph.\\n\\nMath $x^2$ footnote[^n] and again[^n].\\n\\n$$\\ny=\\\\frac{1}{2}\\n$$\\n\\n```math\\na+b\\n```\\n\\n[^n]: Note **body**.\\n\\n```rust\\nfn main() {}\\n```\\n\\n<img src=x onerror="window.injection=true">\\n\\n[file](long.rs#L900)';
              renderMarkdown(markdownHost,markdownSource);
              if(markdownHost.querySelectorAll('.katex').length!==3||markdownHost.querySelectorAll('.markdown-footnoteRef').length!==2||markdownHost.querySelectorAll('.markdown-footnoteBack').length!==2)throw new Error('math or footnotes');
              if(markdownHost.querySelector('img')||window.injection)throw new Error('unsafe HTML');
              window.stableParagraph=markdownHost.firstChild;
              renderMarkdown(markdownHost,markdownSource+'\\n\\nStreaming tail');
              if(stableParagraph!==markdownHost.firstChild)throw new Error('stream remounted stable paragraph');
              const selection=getSelection(),range=document.createRange();range.selectNodeContents(markdownHost.querySelector('.markdown-math'));selection.removeAllRanges();selection.addRange(range);
              const data=new DataTransfer();markdownHost.dispatchEvent(new ClipboardEvent('copy',{bubbles:true,cancelable:true,clipboardData:data}));
              if(!data.getData('text/plain').includes('$x^2$'))throw new Error('math clipboard');selection.removeAllRanges();
            }''')
            page.wait_for_selector('pre.shiki code span[style]', state='attached')
            page.evaluate(r'''async () => {
              const {renderMarkdown}=await import('/markdown.js');const host=document.createElement('div');document.body.append(host);
              const text=String.raw`Compatibility \(x+1\).

\[
y+2
\]

$$ z+3 $$

[^A]: **First paragraph**.

    Second paragraph.

Forward[^a].`;
              renderMarkdown(host,text,false,true);
              if(host.querySelector('.katex')||host.hasAttribute('data-text-interaction-source'))throw new Error('math flashed during streaming');
              renderMarkdown(host,text);
              if(host.querySelectorAll('.katex').length!==3||host.querySelectorAll('.markdown-footnotes li p').length!==2)throw new Error('TeX compatibility or multiline footnotes');
              let opened;host.addEventListener('howhow-open-file',event=>{opened=event.detail;event.stopPropagation()});
              renderMarkdown(host,String.raw`[file](D:\repo\_folder\file.rs:12)`);host.querySelector('a').click();
              if(opened.path!==String.raw`D:\repo\_folder\file.rs`||opened.line!==12)throw new Error('Windows destination separators');
              renderMarkdown(host,'![External image](https://example.invalid/example.png)');
              if(host.querySelector('img')||host.textContent.trim()!=='External image')throw new Error('expected remote image placeholder');
              host.remove();
            }''')
            page.wait_for_function('()=>document.fonts.status==="loaded"')
            assert not failed_assets, failed_assets
            checks.append('行内/块级/围栏数学与静态字体、前置脚注定义和重复回链、TeX 复制、代码高亮；原始 HTML 无效，流式保留既有 DOM')
            page.locator('.summary-body').get_by_role('link', name='file', exact=True).click()
            page.wait_for_function("()=>document.querySelector('.file-document .detail-metadata')?.textContent.includes('第 900 行')")
            page.wait_for_function("()=>[...document.querySelectorAll('.file-document code .line')].some(line=>line.textContent.startsWith('// line 900:'))")
            assert page.evaluate("""()=>{
              const root=document.querySelector('.file-document');
              const line=[...root.querySelectorAll('code .line')].find(line=>line.textContent.startsWith('// line 900:'));
              const rect=line.getBoundingClientRect(), viewport=root.getBoundingClientRect();
              return rect.top>=viewport.top&&rect.top<viewport.bottom-30;
            }""")
            assert '// line 900:' in page.locator('.file-document code').inner_text()
            assert '// line 1:' not in page.locator('.file-document code').inner_text()
            assert len(f.client.snapshot(f.sid)['read_references']) == len(snapshot['read_references'])
            page.evaluate('markdownHost.remove()')
            page.reload()
            page.wait_for_selector('.file-document code')
            assert '// line 900:' in page.locator('.file-document code').inner_text()
            assert page.locator('#draft').inner_text() == '原草稿\n继续保留'
            checks.append('正文链接打开独立文件标签，直达长文件目标行；F5 保留预览窗口、滚动与草稿')

            page.evaluate('''async () => {
              const {renderMarkdown}=await import('/markdown.js');
              const host=document.createElement('div');host.id='range-links';
              host.style.cssText='position:fixed;top:16px;left:110px;z-index:900;background:var(--howhow-bg-base)';
              document.body.append(host);
              renderMarkdown(host,'[片段](long.rs#L900-L904) [冒号](./long.rs:904-906) [单行](long.rs#L905) '+
                '[末尾](long.rs#L1198-L1220) [跨页](long.rs#L12-L1100) [宽行](wide.txt#L40-L42)');
            }''')
            links = page.locator('#range-links')
            preview_requests = []
            page.on('request', lambda request: preview_requests.append(request.post_data_json)
                    if request.url.endswith('/file') else None)

            def marks(first, last):
                page.wait_for_function('''expected => {
                  const actual=[...document.querySelectorAll('.file-document:not([hidden]) [data-file-target]')]
                    .map(row=>Number(row.dataset.fileTarget));
                  return JSON.stringify(actual)===JSON.stringify(expected);
                }''', arg=list(range(first, last + 1)))

            links.get_by_role('link', name='片段', exact=True).click()
            marks(900, 904)
            assert page.locator('[data-file-target="900"]').evaluate('''row => {
              const pane=row.closest('.file-document-scroll');
              const offset=row.getBoundingClientRect().top-pane.getBoundingClientRect().top;
              return offset >= 0 && offset < 140;
            }''')
            links.get_by_role('link', name='冒号', exact=True).click()
            marks(904, 906)
            assert page.locator('[data-dock-tab="file:long.rs"]').count() == 1
            links.get_by_role('link', name='单行', exact=True).click()
            marks(905, 905)
            links.get_by_role('link', name='末尾', exact=True).click()
            marks(1198, 1200)
            page.wait_for_function("()=>!document.querySelector('.file-document [data-file-target]')")

            offset = len(preview_requests)
            with page.expect_response(lambda response: response.url.endswith('/file')) as received:
                links.get_by_role('link', name='跨页', exact=True).click()
            end_line = received.value.json()['range']['end_line']
            assert 12 < end_line < 1100
            marks(12, end_line)
            assert preview_requests[offset:] == [{'path': 'long.rs', 'line': 1}]

            offset = len(preview_requests)
            links.get_by_role('link', name='宽行', exact=True).click()
            marks(40, 42)
            assert [body.get('line') for body in preview_requests[offset:] if 'line' in body] == [20, 40]
            assert f.client.snapshot(f.sid)['read_references'] == snapshot['read_references']
            links.evaluate('node=>node.remove()')
            checks.append('点击链接定位闭区间；同标签切换、清除高亮、文件末尾与分页边界、宽行回退通过')

            page.evaluate("document.dispatchEvent(new CustomEvent('howhow-open-file',{detail:{path:'preview.md'}}))")
            preview = page.locator('.file-document[data-document-id="file:preview.md"]')
            viewer = preview.get_by_role('combobox', name='渲染方式')
            body = preview.locator('.summary-body')
            code = body.locator('code')
            expect(code).to_contain_text('# 预览标题')
            heading = body.get_by_role('heading', name='预览标题', exact=True)
            for _ in range(2):
                viewer.select_option('rendered')
                heading.wait_for()
                assert body.evaluate('node=>node.firstElementChild?.tagName') == 'H1'
                expect(body.locator('strong')).to_have_text('粗体')
                expect(body.get_by_role('listitem')).to_have_text('列表项')
                expect(code).to_have_text('保留围栏代码')
                viewer.select_option('source')
                expect(heading).to_have_count(0)
                expect(code).to_contain_text('# 预览标题')

            viewer.select_option('rendered')
            heading.evaluate('node=>{ window.markdownPreviewHeading=node; }')
            viewer.dispatch_event('change')
            expect(heading).to_be_visible()
            markdown.write_text(markdown_text.replace('列表项', '刷新后的列表项'), encoding='utf-8')
            preview.get_by_role('button', name='刷新文件', exact=True).click()
            expect(body.get_by_role('listitem')).to_have_text('刷新后的列表项')
            assert heading.evaluate('node=>node===window.markdownPreviewHeading')
            expect(code).to_have_text('保留围栏代码')
            checks.append('Markdown 源码与渲染来回切换，无重复源码块；同模式刷新保留未变的标题和围栏代码')

            selection_toolbar(page)
            checks.append('选区浮层在明暗主题均有实底圆角细边框，居中于首个可见选区并限制在视口内')
            # Select finalized assistant text. Quote appends instead of replacing or sending.
            page.evaluate('''() => {
              const body=document.querySelector('.assistant-body [data-text-interaction-source]');
              const range=document.createRange();range.selectNodeContents(body);getSelection().removeAllRanges();getSelection().addRange(range);
              body.dispatchEvent(new PointerEvent('pointerup',{bubbles:true}));
            }''')
            page.get_by_role('button', name='引用', exact=True).click()
            quote = page.locator('#draft [data-reference-kind="quote"]')
            quote.wait_for()
            draft = page.locator('#draft').inner_text()
            assert draft.startswith('原草稿\n继续保留') and len(f.client.snapshot(f.sid)['runs']) == 1
            token = quote.get_attribute('data-reference-token')
            assert token and token.startswith('@quote(') and json.loads(token[7:-1]).strip()
            page.reload()
            quote.wait_for()
            assert quote.get_attribute('data-reference-token') == token
            assert page.locator('#draft').inner_text() == draft
            checks.append('正文选区复制/引用不自动发送；引用追加既有草稿，选区菜单可退出且刷新不丢原文')
            page.evaluate('''async () => {
              const {createNotices}=await import('/notices.js');const host=document.createElement('div');host.id='notice-test-host';document.body.append(host);
              window.testNotify=createNotices(host);const focus=document.activeElement;
              testNotify('First inspectable error');testNotify('Second inspectable error');testNotify('First inspectable error');
              if(host.children.length!==2||document.activeElement!==focus)throw new Error('notice ownership');
              host.querySelector('button').click();if(host.children.length!==1)throw new Error('dismiss');
              testNotify.dismiss('Second inspectable error');if(!host.hidden)throw new Error('dismiss by message');
              for(let i=0;i<12;i++)testNotify('Error '+i);if(host.children.length!==8)throw new Error('unbounded notices');
              testNotify('');host.remove();
            }''')
            checks.append('独立 Toast 与可检查错误记录：去重、逐条关闭、按消息清除、八条上限，焦点和草稿不变')
            page.evaluate('''async () => {
              const {renderToolInspection}=await import('/timeline.js');
              const value={name:'run',state:'error',arguments:'null',result:{error:'InvalidArguments: bad arguments'},call_id:'invalid'};
              const root=renderToolInspection(value);document.body.append(root);
              if(root.querySelector('.details-badge').textContent!=='失败')throw new Error('invalid tool inspection');
              value.command={state:{kind:'finished',outcome:{kind:'exited',code:5}},output:{tail:'failure'},binding:{command:'exit 5',cwd:'.'}};
              root.update(value);
              if(root.querySelector('.details-badge').dataset.tone!=='error')throw new Error('exit 5 shown as success');root.remove();
            }''')
            page.evaluate('''async snapshot => {
              const {createTimeline}=await import('/timeline.js');const host=document.createElement('div');
              const timeline=createTimeline(host,{onLayout(){}});timeline.update(snapshot);
              let button=host.querySelector('[data-turn-process]');if(button.disabled)throw new Error('normal turn cannot fold');button.click();
              if(button.getAttribute('aria-expanded')!=='false')throw new Error('normal fold');
              snapshot=structuredClone(snapshot);snapshot.messages.push({id:'interleaved',run_id:snapshot.runs[0].id,role:'user',blocks:[{kind:'text',text:'steering'}],delivery:{kind:'included'}});
              timeline.update(snapshot);button=host.querySelector('[data-turn-process]');
              if(!button.disabled||button.getAttribute('aria-expanded')!=='true'||!button.querySelector('svg').hasAttribute('hidden'))throw new Error('interleaved turn folded');
              for(const id of ['older-summary','summary-test']){
                snapshot.messages.push({id,role:'summary',run_id:snapshot.runs[0].id,blocks:[{kind:'text',text:'summary'}]});
              }
              snapshot.projection.last_attempt={kind:'committed',run_id:snapshot.runs[0].id,summary_id:'summary-test',covered_messages:9,input_before:9000,input_after:3000};
              timeline.update(snapshot);
              const summaries=[...host.querySelectorAll('.message-compactionSummary')].map(node=>node.textContent);
              if(summaries.length!==2||summaries[0]!=='摘要 7 字符'||!summaries[1].includes('9,000 → 3,000'))throw new Error('summary accounting');
              snapshot.projection.last_attempt={kind:'failed',run_id:snapshot.runs[0].id,reason:'SummaryStillNearTrigger: checkable reason'};timeline.update(snapshot);
              const failed=host.lastElementChild;const toggle=failed.querySelector('button');toggle.click();timeline.update(snapshot);
              if(toggle.ariaExpanded!=='true'||failed.textContent.includes('SummaryStillNearTrigger:'))throw new Error('failed compaction disclosure');
            }''', snapshot)
            checks.append('正常完成过程可折叠；含 Included 插话的过程保持展开；停止/插话无误导箭头，摘要统计与失败检查行保留展开状态')
            page.evaluate('''async snapshot => {
              const {createTimeline} = await import('/timeline.js');
              const runs = [
                {...snapshot.runs[0], id: 'failed-edit', state: {kind: 'finished', outcome: 'failed'},
                  error: 'RepeatedEdit: 相同编辑未改变文件，已停止'},
                {...snapshot.runs[0], id: 'failed-network', state: {kind: 'finished', outcome: 'failed'},
                  error: 'ProviderTransport: 无法连接模型服务'},
                {...snapshot.runs[0], id: 'cancelled', state: {kind: 'finished', outcome: 'cancelled'},
                  error: 'Cancelled: 已停止'},
              ];
              const messages = runs.map(run => ({id: run.id + '-user', run_id: run.id,
                role: 'user', blocks: [{kind: 'text', text: '测试'}], delivery: null}));
              messages.splice(1, 0, {id: 'read-error', run_id: runs[0].id, role: 'assistant',
                blocks: [{id: 'read-error-tool', kind: 'tool', name: 'read_file', state: 'error',
                  arguments: JSON.stringify({path: 'missing.png'}), result: {error: '文件不存在'}}]});
              const current = {...snapshot, runs, messages};
              const host = document.createElement('div');
              const timeline = createTimeline(host, {onLayout(){}});
              timeline.update(current);
              runs.push({...snapshot.runs[0], id: 'active', error: null, state: {kind: 'requesting'}});
              timeline.update(current);
              for (const [id, reason] of [
                ['failed-edit', '相同编辑未改变文件，已停止'], ['failed-network', '无法连接模型服务']
              ]) {
                const turn = host.querySelector(`[data-turn-process="${id}"]`).parentElement;
                const error = turn.querySelector('.run-error');
                if (!error || error.hidden || error.textContent !== reason) throw new Error('lost run error: ' + id);
              }
              if (host.querySelectorAll('.run-error:not([hidden])').length !== 2) throw new Error('duplicate errors');
              if (host.querySelector('[data-turn-process="cancelled"] .turn-label').textContent !== '已停止') {
                throw new Error('missing cancelled status');
              }
              const summary = host.querySelector('[data-tool="read_file"] [data-disclosure-row]');
              if (!summary.textContent.includes('missing.png · 文件不存在')) throw new Error('missing tool path');
            }''', snapshot)
            checks.append('历史轮次各自保留失败原因，折叠工具行显示文件路径和错误')
            page.evaluate('''async snapshot => {
              const {createTimeline} = await import('/timeline.js');
              const run = {...snapshot.runs[0], state: {kind: 'requesting'}};
              const results = [
                {matches: [], complete: true},
                {matches: [], complete: false, truncation: null, errors: ['文件无法读取']},
                {matches: [], complete: false, truncation: 'scan_limit'},
              ];
              const blocks = results.map((result, index) => ({id: 'grep-' + index, kind: 'tool',
                name: 'grep', state: 'ok', result,
                arguments: JSON.stringify({path: '.', pattern: 'needle', ...(index ? {glob: '*.py'} : {})})}));
              const host = document.createElement('div');
              const timeline = createTimeline(host, {onLayout(){}});
              timeline.update({...snapshot, runs: [run],
                messages: [{id: 'grep-message', run_id: run.id, role: 'assistant', blocks}]});
              const labels = ['0 处匹配', '0 处匹配 · 搜索未完成 · 有读取错误', '0 处匹配 · 搜索未完成 · 结果已截断'];
              for (const [index, row] of [...host.querySelectorAll('[data-tool="grep"]')].entries()) {
                const toggle = row.querySelector('[data-disclosure-row]');
                if (!toggle.textContent.includes(index ? '. · needle · *.py' : '. · needle')) {
                  throw new Error('missing grep arguments');
                }
                toggle.click();
                if (row.querySelector('.search-summary').textContent !== labels[index]) {
                  throw new Error('incorrect search completion');
                }
              }
            }''', snapshot)
            checks.append('手动停止只显示一次，搜索工具显示关键词、过滤条件和未完成原因')
            page.locator('.row-root[data-tool="read_file"]').first.locator('[data-disclosure-row]').click()
            page.locator('.row-root[data-tool="read_file"]').first.get_by_role('button', name='查看详情', exact=True).click()
            page.wait_for_selector('.tool-inspection .details-badge')
            assert page.locator('.tool-inspection .details-badge').inner_text() == '已完成'
            assert page.locator('.tool-inspection .details-field .details-location').first.inner_text() == 'sample.py'
            assert page.locator('.tool-inspection .details-group').count() == 2
            page.locator('.tool-inspection .details-group summary').first.click()
            assert not page.locator('.tool-inspection .details-group').first.evaluate('e=>e.open')
            page.evaluate("async()=>{const t=await import('/theme.js');t.setTheme('dark')}")
            checks.append('工具详情显示结果、状态和路径，分组可折叠')
            review = page.locator('[data-rightbar-kind="review"]')
            card = page.locator('.changed-card').first
            changed_file = card.get_by_role('button', name='查看 created.txt 的改动', exact=True)
            changed_file.hover()
            hover = page.locator('[data-hover-diff]')
            unified = hover.locator('[data-review-view="unified"]')
            expect(unified).to_be_visible()
            expect(hover.locator('.changed-previewPath')).to_contain_text('/created.txt')
            expect(hover.locator('.card-header')).to_have_count(0)
            expect(hover.locator('.compare-hunkHeader').first).to_be_hidden()
            expect(unified.locator('.compare-number').first).to_be_visible()
            assert hover.evaluate('''node => {
                const outer = document.querySelector('.changed-card').getBoundingClientRect();
                const bounds = node.getBoundingClientRect();
                return Math.abs(bounds.left - outer.left - 24) < 1
                    && Math.abs(bounds.width - outer.width + 48) < 1
                    && bounds.height <= 420 && bounds.bottom <= innerHeight - 7;
            }''')
            hover.hover()
            assert unified.evaluate('''node => {
                node.scrollTop = 64;
                return node.scrollTop > 0;
            }''')
            expect(hover).to_be_visible()
            page.keyboard.press('Escape')
            expect(hover).to_have_count(0)
            card.get_by_role('button', name='sample.py', exact=False).click()
            expect(review.locator('.change-review-filename')).to_have_text('sample.py')
            expect(review.locator('[data-diff]')).to_have_attribute('data-diff-layout', 'split')
            expect(review.locator('.compare-text').filter(has_text='return 3')).to_be_visible()
            review.get_by_role('button', name='并排比较').click()
            review.get_by_role('button', name='自动换行').click()
            expect(review.locator('[data-diff]')).to_have_attribute('data-diff-layout', 'unified')
            card.get_by_role('button', name='created.txt', exact=False).click()
            expect(review.locator('.change-review-filename')).to_have_text('created.txt')
            expect(page.locator('[data-dock-kind="review"]')).to_have_count(1)
            expect(review.locator('[data-diff]')).to_have_attribute('data-diff-layout', 'unified')
            expect(review.locator('[data-diff]')).to_have_attribute('data-code-wrap', 'true')
            review.get_by_role('button', name='选择审阅文件').click()
            page.get_by_role('menuitemradio', name='sample.py', exact=False).click()
            expect(review.locator('[data-diff]')).to_have_attribute('data-diff-layout', 'unified')
            page.reload()
            expect(review.locator('.change-review-filename')).to_have_text('sample.py')
            expect(review.locator('[data-diff]')).to_have_attribute('data-code-wrap', 'true')
            expect(review.locator('[data-diff]')).to_have_attribute('data-diff-layout', 'unified')
            expect(page.locator('#timeline').get_by_role('link', name='unknown.txt')).to_have_count(0)
            expect(page.locator('#timeline').get_by_role('link', name='delete.txt')).to_have_count(0)
            page.get_by_role('link', name='sample.py#L2', exact=True).click()
            expect(page.locator('[data-rightbar-kind="file"] [data-file-target="2"]')).to_be_visible()
            expect(page.locator('[data-dock-kind="review"]')).to_have_count(1)
            review_tab = page.locator('[data-dock-kind="review"]')
            review_tab.click()
            review.get_by_role('button', name='在侧边栏打开完整文件').click()
            expect(page.locator('[data-dock-kind="file"][aria-selected="true"]')).to_have_count(1)
            checks.append('同一轮复用审阅标签，支持逐文件切换与 F5 恢复；正文路径打开当前文件并定位行号')
            page.locator('#connection').click()
            page.get_by_role('menuitem', name='连接与参数', exact=True).click()
            dialog = page.locator('#connection-dialog')
            assert dialog.get_by_label('默认模型').is_visible()
            assert dialog.get_by_role('button', name='自动检测').is_visible()
            assert dialog.get_by_label('Chat Completions 地址').is_editable()
            for width in [390, 768, 1440]:
                page.set_viewport_size({'width': width, 'height': 900})
                page.wait_for_timeout(100)
                assert dialog.locator('.modal-dialog').evaluate('e=>e.getBoundingClientRect().right<=innerWidth')
                assert dialog.locator('.modal-dialog').evaluate('e=>e.scrollWidth<=e.clientWidth+2')

            page.keyboard.press('Escape')
            assert page.locator('#draft').inner_text() == draft
            assert not page.locator('#send[title], #project[title], #hero-project[title], .card-title[title]').count()
            checks.append('连接表单可编辑，在 390/768/1440 宽度下无溢出，Esc 关闭后保留草稿')
            assert not errors, errors
            assert not failed_assets, failed_assets
            context.close()
            browser.close()
    finally:
        f.close()
    report = {'outcome': 'passed', 'checks': checks, 'user_projects_modified': False}
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
