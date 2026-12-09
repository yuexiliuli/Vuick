//! 主界面菜单栏（文件/编辑/查看/帮助）行为：hover 切换顶层菜单 + 主按钮高亮跟随 +
//! 「查看→主题…」超长子菜单向上翻转 + 顶部菜单面板定位恒定（不随次级开/关被顶/抽搐）
//! + 次级不压进状态栏。三个 bug 的回归护栏。
//!
//! 既有 Dropdown 消费方（PDF 右键 / 音乐换肤 / 选项卡栏 / 文件树）走 `parent_pos` 路径 /
//! 独立订阅，不受「菜单栏互斥模式」影响（ui::menu 自有测试 + pdf/recent 定向回归覆盖）。
//!
//! 标题栏几何：`#title-bar` 在 (0,0)、高 32，`pl_2`(8) + 应用图标(18) + `gap_1`(4)
//! → 菜单栏起点 x≈30；四钮各 `w56 + gap_1(4)`：文件 30..86（心 58）、编辑 90..146（心 118）、
//! 查看 150..206（心 178）、帮助 210..266（心 238）；`items_center` → y 中心 16。
//! （`tests/recent.rs` 点 (36,16) 开文件菜单即在该布局下成立。）

mod common;

use common::*;

/// 渲染收敛（deferred 浮层 + 弹簧）：与 recent.rs `pump_panel` 同款。
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
}

/// 清空最近两类（K8：勿依赖机器真实 config，防 `recent-empty` 断言失真）。
fn clear_recents(app: &Entity<EditorApp>, cx: &mut VisualTestContext) {
    cx.update(|_w, cx| {
        app.update(cx, |app, _| {
            app.model.borrow_mut().recent_folders.clear();
            app.model.borrow_mut().recent_files.clear();
        });
    });
}

/// bug① 红测：打开「文件」菜单（点击）→ hover「编辑」按钮 → 编辑菜单打开、文件菜单关闭
/// （标准菜单栏 hover 切换）。当前红：旧实现每按钮独立 keyed 态、无 hover 切换。
#[gpui::test]
async fn hover_switches_menu_bar_to_other_button(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    settle(cx);
    clear_recents(&app, cx);

    // 点击「文件」（58,16）→ 文件菜单打开（含「打开最近…」根行）。
    cx.simulate_click(gpui::Point::new(px(58.), px(16.)), Default::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-panel").is_some(), "点「文件」应打开菜单");
    assert!(
        cx.debug_bounds("recent-menu-open").is_some(),
        "文件菜单应含「打开最近…」根行"
    );
    let file_panel = cx.debug_bounds("menu-panel").expect("文件菜单应在场");

    // hover「编辑」（118,16）→ 切到编辑菜单：文件菜单关闭、编辑菜单打开（面板随按钮下移）。
    cx.simulate_mouse_move(gpui::point(px(118.), px(16.)), None, Default::default());
    settle(cx);
    assert!(
        cx.debug_bounds("recent-menu-open").is_none(),
        "hover 切走后文件菜单应关闭（旧行为红：文件菜单保持）"
    );
    let edit_panel = cx.debug_bounds("menu-panel").expect("编辑菜单应打开");
    assert!(
        (edit_panel.left() - file_panel.left()).abs() >= px(20.),
        "编辑菜单应对齐编辑按钮（左缘 {} vs 文件 {}", edit_panel.left(), file_panel.left()
    );
}

/// bug① 附着：hover 切换后，指针仍停在打开菜单的按钮上时菜单保持打开（不误关）；
/// 再点同一按钮 → 关闭。
#[gpui::test]
async fn hover_switch_stays_until_click_again(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    settle(cx);
    clear_recents(&app, cx);

    cx.simulate_click(gpui::Point::new(px(58.), px(16.)), Default::default());
    settle(cx);
    cx.simulate_mouse_move(gpui::point(px(118.), px(16.)), None, Default::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-panel").is_some(), "切到编辑后编辑菜单应保持打开");

    // 指针停在编辑按钮上（已在 (118,16)）→ 菜单不因 hover 关、不因指针停留自动消失。
    settle(cx);
    assert!(cx.debug_bounds("menu-panel").is_some(), "指针停留时菜单应保持打开");

    // 再点「编辑」→ 关闭。
    cx.simulate_click(gpui::Point::new(px(118.), px(16.)), Default::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-panel").is_none(), "再点同一按钮应关闭菜单");
}

/// 点击菜单项（非 keep_open）→ 整链关闭 + 共享组态清空（主按钮高亮/菜单消失）。
/// 守护 `open_menubar_menu` 订阅的 dismiss→清 shared 闭环。判别力：item 点击后即使
/// 旧实现只清 keyed 态、`open_id` 残留，menu-panel 层仍会消失、tabs+1 也成立（不强）；
/// 故末尾**hover「编辑」并断言 `menu-panel` 仍 None**——若 `open_id` 残留，hover 编辑会
/// 走「状态开启下 hover 其它按钮→切换」路径把编辑菜单打开 → 此断言红。
#[gpui::test]
async fn clicking_menu_item_dismisses_and_surfaces_shared_state(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    settle(cx);
    clear_recents(&app, cx);
    let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());

    // 打开「文件」→ 点「新建文件」（menu-item-0）→ 菜单整链关闭 + 新 tab 产生。
    cx.simulate_click(gpui::Point::new(px(58.), px(16.)), Default::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-panel").is_some(), "文件菜单应打开");
    let first = cx
        .debug_bounds("menu-item-0")
        .expect("首项「新建文件」应在场")
        .center();
    cx.simulate_mouse_move(first, None, Default::default());
    settle(cx);
    cx.simulate_click(first, Default::default());
    settle(cx);
    assert!(
        cx.debug_bounds("menu-panel").is_none(),
        "点击菜单项应关闭菜单（共享组态清空）"
    );
    let tabs_after = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
    assert_eq!(tabs_after, tabs_before + 1, "「新建文件」应新建一个选项卡");

    // 判别力：hover「编辑」不应把编辑菜单打开——若 dismiss 后 `open_id` 残留（旧实现只清
    // keyed 态），此处 hover 会走 hover 切换路径打开编辑菜单 → menu-panel 应出现 → 本断言红。
    cx.simulate_mouse_move(gpui::point(px(118.), px(16.)), None, Default::default());
    settle(cx);
    assert!(
        cx.debug_bounds("menu-panel").is_none(),
        "菜单项点击关闭后 `open_id` 应已清空：hover「编辑」不应重新打开菜单"
    );
}

/// bug② 红测：「查看→主题…」次级打开时，主菜单面板顶部 y 必须恒定（与次级开/关无关）。
/// 当前红：次级作为流式兄弟把 union 撑高 → shell snap 把整盒上顶 → 面板 top 变化。
#[gpui::test]
async fn view_main_panel_stays_fixed_when_theme_submenu_opens(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    settle(cx);
    clear_recents(&app, cx);

    // 点「查看」（178,16）→ 查看菜单打开；记录面板顶部。
    cx.simulate_click(gpui::Point::new(px(178.), px(16.)), Default::default());
    settle(cx);
    let panel_before = cx.debug_bounds("menu-panel").expect("查看菜单应在场");

    // hover「主题…」→ 次级展开。
    let theme = cx
        .debug_bounds("menu-theme-submenu")
        .expect("「主题…」行应在场")
        .center();
    cx.simulate_mouse_move(theme, None, Default::default());
    settle(cx);
    assert!(cx.debug_bounds("menu-flyout").is_some(), "悬停「主题…」应展开次级");

    let panel_after = cx.debug_bounds("menu-panel").expect("父面板应在场");
    assert_eq!(
        panel_before.top(),
        panel_after.top(),
        "主菜单面板顶部应恒定（不受次级开/关影响）；开次级前 {} vs 开后 {}",
        panel_before.top(),
        panel_after.top()
    );
    assert_eq!(
        panel_before.left(),
        panel_after.left(),
        "主菜单面板左缘也应恒定"
    );
}

/// bug③ 红测：「查看→主题…」次级下方放不下 → **向上翻转**；且底边不压进状态栏。
/// 当前红：次级走流式兄弟（永不翻转）、union 被 snap 时压进状态栏区。
#[gpui::test]
async fn theme_submenu_flips_up_and_stays_above_status_bar(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    settle(cx);
    clear_recents(&app, cx);

    cx.simulate_click(gpui::Point::new(px(178.), px(16.)), Default::default());
    settle(cx);
    let theme = cx
        .debug_bounds("menu-theme-submenu")
        .expect("「主题…」行应在场")
        .center();
    cx.simulate_mouse_move(theme, None, Default::default());
    settle(cx);
    let fly = cx.debug_bounds("menu-flyout").expect("次级应在场");
    let row = cx.debug_bounds("menu-theme-submenu").expect("根行应在场");
    assert!(
        fly.top() < row.top(),
        "下方放不下应向上翻（次级顶 {} < 根行顶 {}）",
        fly.top(),
        row.top()
    );
    // 次级底不越过状态栏顶（`status-bar` debug_selector，底栏顶 = 720 - 23 = 697）。
    let sb = cx.debug_bounds("status-bar").expect("状态栏应在场");
    assert!(
        fly.bottom() <= sb.top(),
        "次级底 {} 不应压进状态栏（状态栏顶 {}）",
        fly.bottom(),
        sb.top()
    );
}
