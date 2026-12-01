"""Native-module UI experience checks using disposable workspaces and a controlled model."""
import json
from pathlib import Path
from playwright.sync_api import expect, sync_playwright
from mutation_acceptance import MutationFixture, EditModel

MODEL='koboldcpp/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M'


class LocalModel(EditModel):
    def do_GET(self):
        values={'/v1/models':{'data':[{'id':MODEL},{'id':'mock'}]},
                '/api/extra/version':{'result':'KoboldCpp','version':'1.117.1','jinja':True},
                '/props':{'model_path':MODEL,'chat_template':'{{ enable_thinking }}'}}
        self.send_response(200);self.send_header('Content-Type','application/json');self.end_headers()
        self.wfile.write(json.dumps(values.get(self.path,{})).encode())


def project_menu(page):
    page.locator('.workspace-projectRow').first.click(button='right')


def main():
    checks=[];f=MutationFixture(model_handler=LocalModel)
    try:
        connection=f.client.call('/api/bootstrap')['connection']
        f.client.call('/api/connection',{**connection,'model':MODEL},'PUT')
        with sync_playwright() as p:
            browser=p.chromium.launch(channel='msedge',headless=True)
            context=browser.new_context(viewport={'width':1440,'height':1000},color_scheme='light',reduced_motion='reduce')
            context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
            page=context.new_page();errors=[];page.on('pageerror',lambda e:errors.append(str(e)))
            page.goto(f.client.url);page.wait_for_selector('#draft[contenteditable=true]')
            draft=page.locator('#draft');draft.fill('保留草稿\n不重置光标');draft.press('End')
            page.wait_for_timeout(400)
            page.locator('#hero-project').click();page.get_by_role('menuitem',name='输入目录路径…',exact=True).click();page.locator('#project-form input').fill('relative')
            page.locator('#project-form button[type=submit]').click();page.wait_for_selector('#project-form .dialog-error:not(:empty)')
            assert page.locator('#project-form .dialog-error').inner_text()=='请输入实际项目目录的绝对路径。'
            page.keyboard.press('Escape');page.locator('#hero-project').click();page.get_by_role('menuitem',name='输入目录路径…',exact=True).click()
            assert page.locator('#project-form .dialog-error').inner_text()==''
            page.keyboard.press('Escape');assert draft.inner_text()=='保留草稿\n不重置光标'
            checks.append('手填非法路径显示中文正文；再次打开清空旧报错，草稿保留')

            project_menu(page);page.get_by_role('menuitem',name='重命名工作区',exact=True).click()
            page.locator('dialog[open] input').fill('我的虚拟项目');page.get_by_role('button',name='重命名',exact=True).click()
            page.wait_for_function("()=>document.querySelector('#project').textContent==='我的虚拟项目'")
            page.reload();page.wait_for_function("()=>document.querySelector('#project').textContent==='我的虚拟项目'")
            project_menu(page);page.get_by_role('menuitem',name='移除工作区',exact=True).click()
            page.get_by_role('button',name='移除工作区',exact=True).click()
            page.wait_for_function("()=>document.querySelector('.workspace-projectRow .workspace-title')?.textContent==='未分组'")
            page.reload();page.wait_for_function("()=>document.querySelector('.workspace-projectRow .workspace-title')?.textContent==='未分组'")
            assert (f.project/'sample.py').exists() and draft.inner_text()=='保留草稿\n不重置光标'
            ungrouped=page.locator('[data-project="$ungrouped"] .workspace-projectRow').first
            assert ungrouped.inner_text()=='未分组'
            ungrouped.hover();page.wait_for_timeout(900)
            assert page.locator('[data-hover-card]:visible').count()==0
            assert page.locator('#history').get_by_text('输入项目路径',exact=True).count()==0
            assert page.locator('#add-workspace').is_visible()
            other_project=Path(f.temp.name)/'另一个未分组项目';other_project.mkdir()
            other=f.client.call('/api/sessions',{'project':str(other_project),'register_project':False})['id']
            f.client.call(f'/api/sessions/{other}/draft',{'text':'另一份未发送草稿'},'PUT')
            page.locator(f'[data-session-id="{other}"]').wait_for()
            page.locator(f'[data-session-id="{f.sid}"]').drag_to(page.locator(f'[data-session-id="{other}"]'),target_position={'x':20,'y':5})
            page.wait_for_function("id=>document.querySelector('[data-project=\"$ungrouped\"] [data-session-id]')?.dataset.sessionId===id",arg=f.sid)
            assert f.client.call('/api/navigation')['session_orders']['$ungrouped'][0]==f.sid
            page.locator('#hero-project').click();page.get_by_role('menuitem',name='输入目录路径…',exact=True).click();page.locator('#project-form input').fill(f'  "{f.project}"  ')
            page.locator('#project-form button[type=submit]').click()
            page.wait_for_function("()=>document.querySelector('.workspace-projectRow .workspace-title')?.textContent!=='未分组'")
            checks.append('项目显示名同步顶栏并跨 F5；移除归入未分组、草稿可见并支持拖排，保留磁盘，手填加回同一项目')
            page.locator(f'[data-session-id="{f.sid}"]').click();page.wait_for_function("()=>document.querySelector('#draft').innerText.includes('保留草稿')")

            assert page.locator('#connection-label').inner_text()=='Gemma4 12B'
            page.locator('#connection').click();page.wait_for_timeout(250)
            assert page.locator('#connection').evaluate('e=>e===document.activeElement')
            page.get_by_role('menuitem',name='思考强度',exact=False).click()
            for label in ['默认','关闭','最少','低','中','高']:assert page.get_by_role('menuitemradio',name=label,exact=True).is_visible()
            page.get_by_role('menuitemradio',name='中',exact=True).click()
            page.wait_for_function("()=>document.querySelector('.model-triggerEffort')?.textContent==='中'")
            assert draft.inner_text()=='保留草稿\n不重置光标'
            page.reload();page.wait_for_function("()=>document.querySelector('.model-triggerEffort')?.textContent==='中'")
            page.locator('#new-chat').click();page.wait_for_function("()=>document.querySelector('.model-triggerEffort')?.textContent==='默认'")
            page.locator(f'[data-session-id="{f.sid}"]').click();page.wait_for_function("()=>document.querySelector('.model-triggerEffort')?.textContent==='中'")
            checks.append('短模型名、原始 ID 提示、按服务能力提供六选项；异步加载保焦点，等级按聊天保存')
            page.locator('#connection').click();page.keyboard.press('ArrowDown');page.keyboard.press('Tab')
            page.wait_for_selector('[data-model-menu] [role=menuitemradio]')
            page.keyboard.press('Escape');page.wait_for_selector('[data-model-menu] [role=menuitem]')
            page.keyboard.press('Shift+Tab');page.wait_for_selector('[data-model-menu]',state='detached')
            page.route('**/api/models', lambda route: route.fulfill(json={
                'base_url': connection['base_url'],
                'data': [{'id': MODEL, 'name': 'Gemma4 12B', 'capability': {'kind': 'unknown'},
                          'context_capacity': None}],
            }))
            page.locator('#connection').click();page.wait_for_timeout(100)
            page.get_by_role('menuitem',name='思考强度',exact=False).click()
            expect(page.locator('[data-model-menu] [role=menuitemradio]')).to_have_count(1)
            page.get_by_role('menuitemradio',name='默认',exact=True).click()
            page.wait_for_selector('[data-model-menu]',state='detached');page.unroute('**/api/models')
            assert f.client.snapshot(f.sid)['model_selection']['reasoning']=='default'

            page.locator('#settings').click();page.get_by_role('button',name='深色',exact=True).click()
            assert page.locator('body').get_attribute('data-howhow-dark-theme') is not None
            page.get_by_role('button',name='关闭设置',exact=True).click();page.reload()
            page.wait_for_selector('body[data-howhow-dark-theme]')
            page.locator('#settings').click();page.get_by_role('button',name='跟随系统',exact=True).click()
            page.emulate_media(color_scheme='light');page.wait_for_function("()=>!document.body.hasAttribute('data-howhow-dark-theme')")
            page.emulate_media(color_scheme='dark');page.wait_for_selector('body[data-howhow-dark-theme]')
            page.get_by_role('button',name='浅色',exact=True).click();page.emulate_media(color_scheme='dark')
            assert page.locator('body').get_attribute('data-howhow-dark-theme') is None
            page.get_by_role('button',name='模型',exact=True).click();page.get_by_role('button',name='当前连接与自动检测',exact=True).click();page.wait_for_selector('#connection-dialog[open]')
            assert page.locator('#connection-form select option').first.inner_text()=='Gemma4 12B'
            page.locator('#connection-form input[name=base_url]').fill('http://127.0.0.1:1/v1')
            page.locator('#load-models').click();page.wait_for_selector('#connection-form .dialog-error details')
            assert page.locator('#connection-form .dialog-error > span').inner_text()=='无法连接本地模型，请检查服务地址和运行状态。'
            page.locator('#connection-form .dialog-error summary').click();assert '127.0.0.1' in page.locator('#connection-form .dialog-error pre').inner_text()
            page.keyboard.press('Escape');assert draft.inner_text()=='保留草稿\n不重置光标'
            checks.append('原版外观选择浅/深/系统；F5 保留，系统变更仅跟随模式生效，连接入口保留草稿')

            # Picker is real in native_picker.py; here control completion across browser F5.
            operation={};complete=False
            def picker(route):
                nonlocal operation
                if route.request.method=='POST':
                    incoming=route.request.post_data_json
                    assert not operation or incoming['id']==operation['id']
                    operation=incoming
                result={'id':operation['id'],'kind':'selected' if complete else 'selecting'}
                if complete:result['path']='sample.py'
                route.fulfill(json=result)
            page.route('**/api/pickers*',picker);page.route('**/api/pickers/**',picker)
            page.locator('#rightbar-open').click()
            page.get_by_role('button',name='打开项目文件',exact=False).click()
            page.wait_for_function("()=>!!localStorage.getItem('howhow.picker')")
            page.reload();page.wait_for_timeout(400);complete=True
            page.wait_for_selector('[data-rightbar-kind="file"] code span[style]')
            assert page.evaluate("()=>localStorage.getItem('howhow.picker')") is None
            assert not f.client.snapshot(f.sid)['read_references']
            code=page.locator('[data-rightbar-kind="file"] code');code.wait_for()
            page.evaluate("()=>{const n=document.querySelector('[data-rightbar-kind=file] code');const r=document.createRange();r.selectNodeContents(n);getSelection().removeAllRanges();getSelection().addRange(r)}")
            selected=page.evaluate('()=>getSelection().toString()')
            (f.project/'sample.py').write_text('def value():\n    return 99\n',encoding='utf-8')
            page.locator('[data-rightbar-kind=file] button[aria-label="刷新文件"]').click()
            assert page.evaluate('()=>getSelection().toString()')==selected
            page.evaluate('()=>getSelection().removeAllRanges()')
            page.wait_for_function("()=>document.querySelector('[data-rightbar-kind=file] code').textContent.includes('return 99')")
            page.locator('[data-rightbar-kind=file] code').evaluate('e=>window.keptCode=e')
            page.locator('[data-rightbar-kind=file] button[aria-label="刷新文件"]').click();page.wait_for_timeout(250)
            assert page.evaluate('()=>window.keptCode.isConnected')
            checks.append('文件选择中 F5 按同一操作 ID 接续；预览不授予编辑资格，更新保留选区，版本未变不重建 DOM')
            assert not errors,errors
            context.close();browser.close()
        report={'outcome':'passed','checks':checks,'user_projects_modified':False}
        print(json.dumps(report,ensure_ascii=False,indent=2))
    finally:f.close()


if __name__=='__main__':main()
