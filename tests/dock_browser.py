"""Layout invariants and live tool documents in the actual native ES module UI."""
import json
from playwright.sync_api import expect, sync_playwright
from shell_acceptance import fixture, command


def main():
    first = '\x1b[32;1mfirst-marker\x1b[0m\r\n'
    padding = 16384 - len(first) - len('\x1b[3')
    script = ('\n'.join([
        '$esc = [char]27',
        '[Console]::Write("${esc}[32;1mfirst-marker${esc}[0m`r`n")',
        'Start-Sleep -Seconds 5',
        f"[Console]::Write('x' * {padding})",
        '[Console]::Write("${esc}[32;1mlast-marker`r`nstill-green${esc}[0m`r`nplain-marker")',
    ]))
    f = fixture([(script, '.', 15)])
    checks = []
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(channel='msedge', headless=True)
            context = browser.new_context(viewport={'width':1440,'height':1000},reduced_motion='reduce')
            context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
            page = context.new_page(); errors = [];page.on('pageerror',lambda e:errors.append(str(e)))
            page.goto(f.client.url);page.wait_for_function("()=>document.querySelector('#draft').isContentEditable")
            result = page.evaluate("""async()=>{
              const d=await import('/dock.js');
              const test=(value,label)=>{if(!value)throw new Error(label)};
              const migrated=d.loadLayout({view:'expanded',mode:'push',tabs:[{kind:'tool',reference:'old',scrollTop:12},{kind:'tool',reference:'old'}],selected:'tool'});
              test(migrated.version===2&&migrated.tabs.length===1&&migrated.panes[0].selected==='tool:old','legacy migration');
              const state=d.emptyLayout();state.view='expanded';
              for(const id of ['a','b','c']){state.tabs.push({id,kind:'tool',reference:id,scrollTop:0});state.panes[0].tabs.push(id)}state.panes[0].selected='a';
              const second=d.splitPane(state,'main','right','b');
              test(second&&state.panes.length===2&&!d.splitPane(state,'main'),'two-pane limit');
              d.floatTab(state,'b',{x:-500,y:10000,width:380,height:300});
              test(state.panes.length===1&&state.floats.length===1&&state.floats[0].rect.x===0,'float settlement');
              d.moveTab(state,'b','main',0);test(state.floats.length===0&&state.panes[0].tabs[0]==='b','redock');
              d.closeTab(state,'b');test(d.loadLayout(structuredClone(state)).tabs.length===2,'close invariants');
              const duplicate=structuredClone(state);duplicate.panes[0].tabs.push('a');test(d.loadLayout(duplicate).tabs.length===0,'duplicate placement rejected');
              const malformed=structuredClone(state);malformed.tabs[0].scrollTop=-1;test(d.loadLayout(malformed).tabs.length===0,'invalid scroll rejected');
              return true;
            }""")
            assert result
            checks.append('实际 ES Modules：旧布局迁移、去重、两栏上限、浮窗/收回/关闭不丢文档；拒绝重复布局和无效滚动值')
            draft=page.locator('#draft');draft.fill('详情流式更新不能覆盖此草稿')
            f.start(); command(f,kind='awaiting_approval')
            tool=page.locator('.row-root[data-tool="run"]').first
            tool.locator('[data-disclosure-row]').click();tool.get_by_role('button',name='查看详情',exact=True).click()
            detail=page.locator('.tool-inspection:visible');detail.wait_for()
            assert 'awaiting_approval' in detail.locator('.detail-metadata').first.inner_text()
            page.get_by_role('button',name='本次允许',exact=True).click()
            page.wait_for_function("()=>document.querySelector('[data-inspection-live-output]')?.textContent.includes('first-marker')")
            live = detail.locator('[data-inspection-live-output]')
            expect(live.locator('span').get_by_text('first-marker', exact=True)).to_have_css('font-weight', '700')
            page.evaluate("""()=>{window.retainedInspection=document.querySelector('.tool-inspection');const node=retainedInspection.querySelector('pre').firstChild;const r=document.createRange();r.setStart(node,0);r.setEnd(node,10);getSelection().removeAllRanges();getSelection().addRange(r);window.retainedSelection=getSelection().toString()}""")
            page.wait_for_timeout(350)
            assert page.evaluate('()=>retainedInspection===document.querySelector(".tool-inspection")&&getSelection().toString()===retainedSelection')
            assert 'running' in detail.locator('.detail-metadata').first.inner_text()
            f.client.wait_finished(f.sid)
            page.wait_for_function("()=>document.querySelector('[data-inspection-live-output]')?.textContent.includes('last-marker')")
            assert 'finished' in detail.locator('.detail-metadata').first.inner_text()
            record = command(f, kind='finished')
            raw = f.client.call(f'/api/sessions/{f.sid}/outputs', {'output_id': record['output_id'], 'offset': 0, 'limit': 16384})
            assert raw['content'] == first + 'x' * padding + '\x1b[3'
            saved = detail.locator('[data-inspection-saved-output]')
            load_more = detail.get_by_role('button', name='继续读取输出', exact=True)
            expect(load_more).to_be_visible()
            first_marker = saved.locator('span').get_by_text('first-marker', exact=True)
            expect(first_marker).to_have_css('font-weight', '700')
            expect(first_marker).to_have_css('color', 'rgb(34, 197, 94)')
            assert saved.text_content() == 'first-marker\n' + 'x' * padding
            load_more.click()
            last_marker = saved.locator('span').get_by_text('last-marker', exact=True)
            expect(last_marker).to_have_css('font-weight', '700')
            expect(last_marker).to_have_css('color', 'rgb(34, 197, 94)')
            expect(saved.locator('span').get_by_text('still-green', exact=True)).to_have_css('color', 'rgb(34, 197, 94)')
            assert saved.text_content() == 'first-marker\n' + 'x' * padding + 'last-marker\nstill-green\nplain-marker'
            expect(load_more).to_be_hidden()
            assert page.evaluate('()=>retainedInspection===document.querySelector(".tool-inspection")&&getSelection().toString()===retainedSelection')
            assert draft.inner_text()=='详情流式更新不能覆盖此草稿'
            page.reload();page.wait_for_selector('.tool-inspection [data-inspection-live-output]')
            assert 'last-marker' in page.locator('[data-inspection-live-output]').inner_text()
            expect(first_marker).to_have_css('color', 'rgb(34, 197, 94)')
            assert draft.inner_text()=='详情流式更新不能覆盖此草稿'
            checks.append('真实 PowerShell 审批→执行→结束：已打开详情订阅 SSE；输出持续更新；原 DOM/选区/草稿保留；F5 恢复')
            checks.append('实时与已保存输出解析 ANSI；已保存日志原样保留，跨分页的颜色指令补齐后正确渲染')
            assert not errors,errors
            context.close();browser.close()
    finally:
        f.close()
    result={'outcome':'passed','checks':checks,'user_projects_modified':False}
    print(json.dumps(result,ensure_ascii=False,indent=2))


if __name__=='__main__':main()
