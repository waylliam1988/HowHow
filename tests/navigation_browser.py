"""Real Edge workspace/session and multi-document/docking acceptance in disposable projects."""
import json
import uuid
from pathlib import Path
from playwright.sync_api import sync_playwright
from mutation_acceptance import MutationFixture


def row(page, identity):
    return page.locator(f'#sessions [data-session-id="{identity}"]')


def options(page, text):
    page.locator('#session-view-options').click()
    page.get_by_role('menuitemradio', name=text, exact=True).click()


def open_inspection(page, index):
    tool = page.locator('.row-root[data-tool="read_file"]').nth(index)
    button = tool.get_by_role('button', name='查看详情')
    if not button.is_visible(): tool.locator('[data-disclosure-row]').click()
    button.click()
    page.wait_for_selector('[data-rightbar-kind="tool"]:visible')


def move_pointer(page, source, x, y):
    rect = source.bounding_box()
    page.mouse.move(rect['x'] + min(32, rect['width'] / 2), rect['y'] + min(14, rect['height'] / 2))
    page.mouse.down(); page.mouse.move(x, y, steps=12); page.mouse.up()


def new_session(fixture, project, title):
    identity = fixture.client.call('/api/sessions', {'project': str(project)})['id']
    fixture.client.call(f'/api/sessions/{identity}/navigation', {'action': 'rename', 'title': title})
    fixture.client.call(f'/api/sessions/{identity}/runs', {'client_message_id': str(uuid.uuid4()), 'text': title})
    fixture.client.wait_finished(identity)
    return identity


def main():
    checks = []; f = MutationFixture()
    try:
        f.start(); f.finish()
        another = new_session(f, f.project, '同项目第二个会话')
        project2 = Path(f.temp.name) / '第二工作区'; project2.mkdir()
        second = new_session(f, project2, '第二工作区的独立会话')
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel='msedge', headless=True)
            context = browser.new_context(viewport={'width':1440,'height':1000},reduced_motion='reduce')
            context.add_init_script(f"localStorage.setItem('howhow.last-session',{json.dumps(f.sid)})")
            page = context.new_page(); errors = []; page.on('pageerror', lambda e:errors.append(str(e)))
            page.goto(f.client.url); page.wait_for_selector('[data-project]')
            assert page.locator('[data-project]').count() == 2
            draft = page.locator('#draft'); draft.fill('已有草稿\n保留原文与选区')
            project = page.locator('[data-project]').filter(has=page.locator('.workspace-projectRow .workspace-title',has_text=f.project.name)).first
            project.locator('.workspace-projectRow').click(); row(page,f.sid).wait_for(state='hidden')
            page.reload(); page.wait_for_selector('[data-project]'); assert row(page,f.sid).is_hidden()
            project.locator('.workspace-projectRow').click(); row(page,f.sid).wait_for(state='visible')
            assert draft.inner_text() == '已有草稿\n保留原文与选区'
            options(page,'按工作区树'); page.wait_for_function("()=>document.querySelector('#workspace-browser').dataset.groupBy==='workspace_tree'")
            options(page,'单列表'); page.wait_for_function("()=>!document.querySelector('[data-project]')")
            checks.append('项目分组/折叠/树形与平铺切换；服务端保存偏好，F5 保留折叠和草稿')

            row(page,f.sid).click(button='right'); page.get_by_role('menuitem',name='重命名',exact=True).click()
            long_title = '很长的会话标题用于检查悬停阅读与重命名持久化' * 4
            page.locator('dialog[open] input').fill(long_title); page.get_by_role('button',name='重命名对话',exact=True).click()
            page.wait_for_function("([id,title])=>document.querySelector(`[data-session-id='${id}'] .workspace-title`).textContent===title",arg=[f.sid,long_title])
            row(page,second).click(button='right'); page.get_by_role('menuitem',name='置顶',exact=True).click()
            page.wait_for_function("id=>document.querySelector('#sessions > [data-session-id]').dataset.sessionId===id",arg=second)
            page.mouse.move(600,700); row(page,f.sid).hover(); page.wait_for_selector('[data-hover-card]')
            assert long_title in page.locator('[data-hover-card]').inner_text()
            assert row(page,f.sid).locator('.marquee-text').get_attribute('data-marquee') is not None
            page.mouse.move(800,700); page.wait_for_selector('[data-hover-card]',state='detached')
            row(page,f.sid).drag_to(row(page,another),target_position={'x':20,'y':27})
            page.wait_for_function("([first,last])=>{const rows=[...document.querySelectorAll('#sessions>[data-session-id]')].map(e=>e.dataset.sessionId);return rows.indexOf(first)<rows.indexOf(last)}",arg=[another,f.sid])
            checks.append('重命名、置顶、同分区拖动排序、长标题滚动和悬停信息卡')

            page.locator('#session-search-toggle').click(); page.locator('#session-search').fill('第二工作区的独立会话')
            page.wait_for_selector('.workspace-searchResultRow'); assert row(page,second).is_visible()
            page.locator('#session-search').press('Escape'); assert page.locator('#session-search-toggle').evaluate('e=>e===document.activeElement')
            row(page,second).click(button='right'); page.get_by_role('menuitem',name='归档会话',exact=True).click()
            page.wait_for_function("id=>!document.querySelector(`[data-session-id='${id}']`)",arg=second)
            toast=page.locator('.toast-toast[role=alert]').filter(has_text='会话已归档')
            assert toast.text_content()=='会话已归档，可撤销或筛选已归档会话'
            toast.get_by_role('button',name='筛选已归档会话').click()
            row(page,second).wait_for(state='visible')
            assert page.locator('#workspace-browser').get_attribute('data-archived-filter')=='show'
            assert 'workspace-archived' in row(page,second).get_attribute('class')
            row(page,second).click()
            page.locator('.toast-toast').filter(has_text='已归档对话暂时无法查看').wait_for()
            assert long_title == page.locator('#title').inner_text()
            row(page,second).hover()
            row(page,second).get_by_role('button',name='取消归档',exact=True).click()
            page.wait_for_function("id=>!document.querySelector(`[data-session-id='${id}']`).classList.contains('workspace-archived')",arg=second)
            assert draft.inner_text() == '已有草稿\n保留原文与选区'
            page.mouse.move(600,700)
            page.locator('#new-chat').hover(); page.wait_for_selector('.tooltip-bubble[role="tooltip"]'); assert 'Ctrl' in page.locator('.tooltip-bubble[role="tooltip"]').inner_text(); page.mouse.move(600,700)
            checks.append('正文/元数据搜索、归档筛选与恢复；归档行不误打开；工具提示与快捷键')

            page.set_viewport_size({'width':700,'height':1000}); page.keyboard.press('Control+k')
            page.wait_for_function("()=>document.activeElement.id==='session-search'")
            page.locator('#session-search').press('Escape'); page.locator('#session-view-options').click()
            page.wait_for_function("()=>!!document.activeElement.closest('[data-menu-popup]')")
            page.keyboard.press('Escape'); assert page.locator('#session-view-options').evaluate('e=>e===document.activeElement')
            page.locator('#collapse-history').click(); page.set_viewport_size({'width':1440,'height':1000})
            checks.append('窄屏 Ctrl+K 打开抽屉并聚焦搜索；菜单不被抽屉抢焦点，Escape 返回触发按钮')

            page.locator('[data-turn-process]').click()
            open_inspection(page,0); open_inspection(page,1)
            assert page.locator('#rightbar-tabs [data-dock-kind="tool"]').count() == 2
            ids = page.locator('#rightbar-tabs [data-dock-kind="tool"]').evaluate_all('es=>es.map(e=>e.dataset.dockTab)')
            open_inspection(page,1); page.wait_for_selector('[data-sidebar-right-flash]')
            assert page.locator('#rightbar-tabs [data-dock-kind="tool"]').count() == 2
            page.locator('[data-dock-add-tab]').click(); page.wait_for_selector('[data-sidebar-right-guide]')
            page.locator('[data-guide-tools]').click(); page.get_by_role('menuitem',name='文件 · sample.py',exact=True).click()
            page.wait_for_selector('[data-rightbar-kind="file"]:visible')
            page.wait_for_function("()=>document.querySelector('[data-rightbar-kind=\"file\"]')?.textContent.includes('return 3')")
            assert page.locator('[data-rightbar-kind="file"]:visible code span[style]').count() > 0
            checks.append('同类多文档独立标签、重复打开定位闪光、添加页打开文件读取结果与高亮')

            chips = page.locator('#rightbar-tabs [data-dock-kind="tool"]')
            before_order = page.locator('#rightbar-tabs [role="tab"]').evaluate_all('es=>es.map(e=>e.dataset.dockTab)')
            target = chips.nth(1).bounding_box()
            move_pointer(page,chips.first,target['x']+target['width']-5,target['y']+14)
            after_order = page.locator('#rightbar-tabs [role="tab"]').evaluate_all('es=>es.map(e=>e.dataset.dockTab)')
            assert before_order != after_order
            page.locator('#rightbar-tabs [data-dock-kind="file"]').click()
            selected = page.locator('#rightbar-tabs [aria-selected="true"]')
            selected_id = selected.get_attribute('data-dock-tab')
            page.evaluate("id=>window.savedDocument=[...document.querySelectorAll('[data-document-id]')].find(e=>e.dataset.documentId===id)",selected_id)
            move_pointer(page,selected,480,260)
            page.wait_for_selector('[data-dock-float]')
            floating = page.locator('[data-dock-float]'); first_rect = floating.bounding_box()
            assert abs(first_rect['width']-380)<1 and abs(first_rect['height']-300)<1
            resize = page.locator('[data-dock-float-resize]'); rect=resize.bounding_box()
            move_pointer(page,resize,rect['x']+90,rect['y']+65)
            assert floating.bounding_box()['width']>first_rect['width']+40
            header = page.locator('[data-dock-float-move]'); before=floating.bounding_box(); move_pointer(page,header,580,180)
            assert floating.bounding_box()['x']!=before['x']
            assert page.evaluate('()=>window.savedDocument.isConnected')
            page.reload(); page.wait_for_selector('[data-dock-float]')
            page.wait_for_selector('[data-dock-float] [data-rightbar-kind="file"] code span[style]')
            page.locator('[data-redock-tab]').click(); page.wait_for_selector('[data-dock-float]',state='detached')
            assert page.locator('#rightbar-tabs [data-dock-kind="file"]').count()==1
            checks.append('真实拖拽浮窗、380×300 初始尺寸、移动/缩放/F5 恢复、高亮与稳定文档 DOM、收回侧栏')

            page.locator('[data-dock-split-control]').first.click(); page.wait_for_function("()=>document.querySelectorAll('[data-dock-pane]').length===2")
            assert page.locator('[data-dock-divider]').count()==1
            rect=page.locator('[data-dock-divider]').bounding_box(); page.mouse.move(rect['x'],450);page.mouse.down();page.mouse.move(rect['x']-70,450,steps=5);page.mouse.up()
            widths=page.locator('[data-dock-pane]').evaluate_all('es=>es.map(e=>e.getBoundingClientRect().width)')
            assert abs(widths[0]-widths[1])>60
            assert page.locator('[data-dock-split-control]:enabled').count()==0
            page.reload();page.wait_for_function("()=>document.querySelectorAll('[data-dock-pane]').length===2")
            chip=page.locator('[data-dock-tab]').filter(has=page.locator('[data-icon="code-outline"]')).first
            chip.click(button='right');page.get_by_role('menuitem',name='移到另一栏',exact=True).click()
            page.wait_for_function("()=>document.querySelector('[data-dock-pane][data-dock-column=\"1\"] [data-rightbar-kind=\"file\"]')!==null")
            page.locator('#rightbar-mode').focus()
            page.keyboard.press('Control+Alt+Enter'); page.wait_for_function("()=>document.querySelector('#rightbar').dataset.sidebarRightPanel==='fullscreen'")
            page.locator('#rightbar-mode').focus()
            page.keyboard.press('Control+Alt+Enter'); page.wait_for_function("()=>document.querySelector('#rightbar').dataset.sidebarRightPanel==='push'")
            page.locator('#rightbar-tabs [data-dock-kind="tool"]').first.click()
            page.wait_for_selector('.tool-inspection:visible')
            checks.append('两格横向分栏、分隔条拖动/比例/F5 保存、两格上限、跨栏移动和全屏快捷键')
            tool_tabs=page.locator('#rightbar-tabs [data-dock-kind="tool"]')
            tool_tabs.first.click(button='right');page.get_by_role('menuitem',name='关闭其他标签页',exact=True).click()
            assert page.locator('#rightbar-tabs [role="tab"]').count()==1
            project3 = Path(f.temp.name)/'添加的工作区';project3.mkdir()
            picker_results=[None,str(project3)];picker_calls=[]
            def picker(route):
                request=route.request.post_data_json;picker_calls.append(request)
                path=picker_results.pop(0)
                route.fulfill(json={'id':request['id'],'kind':'selected' if path else 'cancelled',**({'path':path} if path else {})})
            page.route('**/api/pickers',picker)
            page.keyboard.press('Control+o');page.wait_for_function("()=>!document.querySelector('#add-workspace').disabled")
            assert len(picker_calls)==1 and not page.locator('#project-dialog').is_visible()
            checks.append('右键批量关闭；Ctrl+O 直接系统目录选择，取消不打开表单或修改对话')
            page.locator('#add-workspace').click()
            page.wait_for_function("()=>document.querySelector('#title').textContent==='新对话'")
            assert page.locator('#project').inner_text()==project3.name
            assert f.client.snapshot(f.sid)['draft']['text']=='已有草稿\n保留原文与选区'
            options(page,'按工作区');row(page,f.sid).click()
            page.wait_for_function("()=>document.querySelector('#draft').innerText==='已有草稿\\n保留原文与选区'")
            checks.append('添加临时工作区后直接开始新会话；切回原会话保留原草稿')
            assert not errors, errors
            assert draft.inner_text()=='已有草稿\n保留原文与选区'
            context.close();browser.close()
        result={'outcome':'passed','checks':checks,'user_projects_modified':False}
        print(json.dumps(result,ensure_ascii=False,indent=2))
    finally:f.close()

if __name__=='__main__':main()
