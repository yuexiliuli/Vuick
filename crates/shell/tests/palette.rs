//! 命令面板域（palette 单源 target，§8.3）：命令/文件模式、quick open 模糊检索、几何。
//! 断言内部与 lib 单测 `src/app/tests/palette.rs` 逐字一致（P1 测试域化）；
//! `quick_open_collect`/`QUICK_OPEN_MAX_*` 经 §8.6 外提 pub 化、`SidebarView::Toc` 经
//! `shell::app` 访问；`common::init_test` 注入 `VUICK_TEST`。

mod common;

use common::*;

use std::rc::Rc;

    // ---------------------------------------------------------------------
    // P2-8 命令面板：命令模式（Ctrl+Shift+P）+ 文件模式（Ctrl+P）
    // ---------------------------------------------------------------------

    /// 命令模式：Ctrl+Shift+P（ToggleCommandPalette）打开 → 键入过滤缩减命令 →
    /// ↓ 导航 → Enter 执行「新建文件」→ 面板关闭（DismissEvent 清引用）；
    /// 再开 → Esc 关闭且焦点归还打开前的编辑区。
    #[gpui::test]
    async fn command_palette_open_filter_run_and_escape(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 聚焦编辑区（应用级动作经焦点祖先链派发到 App 根 on_action）。
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();

        // Ctrl+Shift+P → 命令面板打开，初始列出全部命令并选中首项。
        cx.dispatch_action(ToggleCommandPalette);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (total, sel) = cx.update(|_w, cx| {
            let p = app.read(cx).palette.as_ref().unwrap().read(cx);
            (p.visible_len(), p.selected())
        });
        assert!(total > 5, "命令面板应列出全部命令，实际={total}");
        assert_eq!(sel, Some(0), "初始应选中首项");

        // 键入「新建」→ 过滤后只剩「新建文件」一条。
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("新建", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (len, label, query) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            (
                p.visible_len(),
                p.visible_label(0).map(str::to_string),
                p.query().to_string(),
            )
        });
        assert_eq!(query, "新建", "查询词应写进面板状态");
        assert_eq!(len, 1, "过滤「新建」应只剩 1 条命令，实际={len}");
        assert_eq!(label.as_deref(), Some("新建文件"));

        // ↓：过滤后仅 1 条 → 环绕回 0；再 Enter 执行「新建文件」。
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let sel2 = cx.update(|_w, cx| palette.read(cx).selected());
        assert_eq!(sel2, Some(0), "单条过滤下 ↓ 应环绕回 0，实际={sel2:?}");
        cx.simulate_keystrokes("enter");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (closed, tabs_len) = cx.update(|_w, cx| {
            (app.read(cx).palette.is_none(), app.read(cx).model.borrow().tabs.len())
        });
        assert!(closed, "Enter 执行后面板应关闭（DismissEvent 清引用）");
        assert_eq!(tabs_len, 2, "「新建文件」应新增一个选项卡，实际={tabs_len}");

        // 再开 → Esc 关闭，且焦点归还打开前的编辑区。
        cx.update(|window, cx| {
            let expected = app.read(cx).editor_focus_handle(cx);
            window.focus(&expected, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleCommandPalette);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert!(cx.update(|_w, cx| app.read(cx).palette.is_some()), "Ctrl+Shift+P 应再打开面板");
        cx.simulate_keystrokes("escape");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (closed2, focused_opt) = cx.update(|window, cx| {
            (app.read(cx).palette.is_none(), window.focused(cx))
        });
        assert!(closed2, "Esc 应关闭面板");
        let expected = cx.update(|_w, cx| app.read(cx).editor_focus_handle(cx));
        assert_eq!(
            focused_opt.as_ref(),
            Some(&expected),
            "关闭后焦点应归还打开前的编辑区"
        );

        // 点击面板外（中心 600px 面板之外的点）→ 关闭（deferred 层 on_mouse_down_out 路径）。
        cx.dispatch_action(ToggleCommandPalette);
        cx.run_until_parked();
        assert!(cx.update(|_w, cx| app.read(cx).palette.is_some()), "面板应再次打开");
        cx.simulate_click(gpui::Point::new(px(900.), px(400.)), Default::default());
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let closed3 = cx.update(|_w, cx| app.read(cx).palette.is_none());
        assert!(closed3, "点击面板外应关闭命令面板");
    }

    /// 文件模式：Ctrl+P（QuickOpenFile）列出已打开文件（含路径提示）→
    /// 键入文件名过滤 → Enter 切到对应选项卡并关闭面板。
    #[gpui::test]
    async fn quick_open_file_lists_and_switches_tabs(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 打开两个真实文件：A 先（下标 1）、B 后（下标 2，活动）。
        let a = std::env::temp_dir().join("gpui-pal-a.md");
        let b = std::env::temp_dir().join("gpui-pal-b.md");
        std::fs::write(&a, "# A\nhello\n").unwrap();
        std::fs::write(&b, "# B\nworld\n").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(a.to_str().unwrap(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(b.to_str().unwrap(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let tab_count = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        assert_eq!(tab_count, 3, "未命名 + A + B 共 3 个选项卡");

        // 聚焦编辑区后 Ctrl+P → 文件模式面板，列出已打开文件（含「打开文件…」入口）。
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        let (mode, n, first_label) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            (
                p.mode(),
                p.visible_len(),
                p.visible_label(0).map(str::to_string),
            )
        });
        assert_eq!(
            mode,
            ui::palette::PaletteMode::Files,
            "Ctrl+P 应为文件模式"
        );
        assert!(n >= 4, "应列出 未命名 + A + B + 打开文件… 至少 4 条，实际={n}");
        assert_eq!(first_label.as_deref(), Some("未命名"), "首项应为首个打开的（未命名）选项卡");

        // 键入 A 的文件名 → 过滤到只剩 A。
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("gpui-pal-a.md", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (len, label) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            (p.visible_len(), p.visible_label(0).map(str::to_string))
        });
        assert_eq!(len, 1, "过滤应只剩 A，实际={len}");
        assert_eq!(label.as_deref(), Some("gpui-pal-a.md"));

        // Enter → 切到 A 的选项卡（下标 1）并关闭面板。
        cx.simulate_keystrokes("enter");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (closed, active) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.palette.is_none(), a.model.borrow().active_tab)
        });
        assert!(closed, "切换后面板应关闭");
        assert_eq!(active, 1, "Enter 后应切回 A 的选项卡，实际={active}");

        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

    /// 面板高度 = 窗口 2/3：列表项多时面板不再探出屏幕底，列表区按剩余高度定高，
    /// 过长内容在容器内内部滚动（右侧自绘滚动条随之出现，见 scrollbar 组件
    /// `hides_when_content_fits`）。
    #[gpui::test]
    async fn command_palette_height_capped_and_list_scrolls(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        let win_h = 600.0_f32;
        cx.simulate_resize(gpui::size(px(700.), px(win_h)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 聚焦编辑区（应用级动作经焦点祖先链派发到 App 根 on_action）。
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleCommandPalette);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert!(cx.update(|_w, cx| app.read(cx).palette.is_some()), "命令面板应打开");

        // 默认命令面板 27 行超过虚拟化阈值（20）：只物化可视带 ± 缓冲，非全量 27 行。
        let rendered = palette_rendered_row_count(cx, 27);
        assert!(
            rendered < 27,
            "27 行命令面板应走虚拟化：物化行数 rendered={rendered} 应 < 27"
        );

        // ① 面板高度 = 窗口 2/3（不随 16+ 条命令的总高增长）。
        let panel = cx.debug_bounds("command-palette").expect("面板应渲染");
        let expect_h = px(win_h * 2.0 / 3.0);
        assert!(
            (panel.size.height - expect_h).abs() < px(1.0),
            "面板高度应为窗口 2/3（{expect_h:?}），实际={:?}",
            panel.size.height
        );
        // 面板顶部 96px 偏移 + 2/3 高恒在窗口内。
        assert!(
            panel.bottom() <= px(win_h),
            "面板不得探出窗口底部：bottom={:?}（窗口高 {win_h}）",
            panel.bottom()
        );

        // ② 列表滚动容器有界（剩余高度）：16+ 条命令在容器内可滚动，而非把面板撑高。
        let scroll = cx
            .debug_bounds("command-palette-scroll")
            .expect("列表滚动容器应渲染");
        assert!(scroll.size.height > px(0.), "列表滚动容器应有正高度：{scroll:?}");
        assert!(
            scroll.size.height < panel.size.height - px(40.),
            "列表滚动容器应为剩余高度并被钳在面板内：scroll={scroll:?} panel={panel:?}"
        );
        let max_off = cx.update(|_w, cx| {
            let p = app.read(cx).palette.as_ref().unwrap().read(cx);
            p.scroll_handle().max_offset().y
        });
        assert!(
            max_off > px(0.),
            "列表溢出时应在容器内可滚动：max_offset={max_off:?}"
        );
    }

    /// 回归（用户报告 #3）：打开文件后 Ctrl+Shift+P 打开面板，面板输入框必须可聚焦与可键入，
    /// 点击不得穿透到下层编辑器。
    ///
    /// 覆盖两条：
    /// ① 打开真实文件（焦点在编辑区）→ 触发 Ctrl+P 路径动作 `ToggleCommandPalette` →
    ///    面板打开时输入框持有焦点；随后键入字符确实写入查询框。
    /// ② 焦点被夺回编辑器（模拟点击穿透后果）→ 鼠标点击面板输入框中心 →
    ///    焦点应收纳到面板输入框（不得停留在编辑器）；随后键入仍写入查询框。
    ///
    /// 历史根因：面板浮层是 `deferred(absolute+flex)` 时 hitbox 位置失真（第一段探针
    /// 最小结构复现），且浮层无 BlockMouse 屏障，点击命中面板元素后仍继续命中下方编辑器、
    /// 编辑器 on_mouse_down 把焦点抢回。修复：全窗包裹去 flex、显式 left/top 定位 + `.occlude()`。
    #[gpui::test]
    async fn palette_input_focusable_and_clickable_after_open_file(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 真实文件（热键路径：先打开文件，焦点落在编辑区）
        let p = std::env::temp_dir().join(format!("gpui-pal-reg-{}.rs", std::process::id()));
        std::fs::write(&p, "fn main() {}\n").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();

        // ① 打开面板（Ctrl+P 同一动作路径）→ 输入框持有焦点
        cx.dispatch_action(ToggleCommandPalette);
        for _ in 0..6 {
            cx.run_until_parked();
        }
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().expect("面板应已打开").clone());
        let input_handle = cx.update(|_w, cx| palette.read(cx).input_handle(cx));
        let focused_on_open = cx.update(|window, cx| window.focused(cx));
        assert_eq!(
            focused_on_open.as_ref(),
            Some(&input_handle),
            "打开面板时输入框应持有焦点"
        );
        cx.simulate_keystrokes("cop");
        cx.run_until_parked();
        let query_after_open = cx.update(|_w, cx| palette.read(cx).query().to_string());
        assert_eq!(query_after_open, "cop", "打开后键入应写入查询框");

        // ② 焦点夺回编辑器（模拟点击穿透的后果）→ 点击输入框应收纳焦点
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        let editor_handle = cx.update(|_w, cx| app.read(cx).editor_focus_handle(cx));
        assert_eq!(
            cx.update(|window, cx| window.focused(cx)).as_ref(),
            Some(&editor_handle),
            "前置：焦点应在编辑区"
        );
        let qb = cx.debug_bounds("command-palette-query").expect("查询框应渲染");
        let click_point = gpui::Point::new(qb.origin.x + qb.size.width / 2., qb.origin.y + qb.size.height / 2.);
        cx.simulate_click(click_point, Default::default());
        cx.run_until_parked();
        cx.run_until_parked();
        let focused_after_click = cx.update(|window, cx| window.focused(cx));
        assert_eq!(
            focused_after_click.as_ref(),
            Some(&input_handle),
            "点击面板输入框应收纳焦点（不得因穿透停留在编辑器）"
        );
        cx.simulate_keystrokes("y");
        cx.run_until_parked();
        let query_after_click_typing = cx.update(|_w, cx| palette.read(cx).query().to_string());
        assert_eq!(
            query_after_click_typing, "copy",
            "点击聚焦后键入应写入查询框"
        );

        // 收尾：Esc 关闭后焦点回落编辑区
        cx.simulate_keystrokes("escape");
        for _ in 0..6 {
            cx.run_until_parked();
        }
        assert!(
            cx.update(|_w, cx| app.read(cx).palette.is_none()),
            "Esc 应关闭面板"
        );
        let _ = std::fs::remove_file(&p);
    }

    /// 外壳无缝直连（阶段一回归）——三块方直角区块的「零缝隙」几何（真实渲染路径
    /// `debug_bounds` 断言）：
    /// - 贴边直角：侧栏左缘贴窗（`origin.x == 0`）、正文块右缘贴窗（`right == 窗宽`）、
    ///   状态栏左/右/底缘贴窗（`origin.x == 0`、`right == 窗宽`、`bottom == 窗高`）；
    /// - 无缝直连（零间距）：侧栏右缘 ↔ 正文块左缘、正文块顶 ↔ 选项卡栏底、
    ///   正文块底 ↔ 状态栏顶，三处间距均 ≈ 0；
    /// - 面板收起时无右缘手柄（`sidebar-resize`）也无旧空间隔（`sidebar-gap`）；
    ///   面板展开时右缘调宽手柄 `sidebar-resize` 渲染（绝对细线内嵌侧栏右缘，非分隔带）；
    /// - 整体收起时 `app-body-with-sidebar` 包裹层一并消失（`sidebar-gap` 恒不存在）。
    #[gpui::test]
    async fn shell_seamless_geometry(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let _ = app;
        let win_w = 980.0f32;
        let win_h = 720.0f32;

        // —— 侧栏展开（默认：活动栏 + 面板收起）——
        let sb = cx
            .debug_bounds("sidebar")
            .expect("侧边栏 sidebar 应渲染");
        let main = cx
            .debug_bounds("app-main-card")
            .expect("正文块 app-main-card 应渲染");
        let tb = cx
            .debug_bounds("tab-bar")
            .expect("选项卡栏 tab-bar 应渲染");
        let st = cx
            .debug_bounds("status-bar")
            .expect("状态栏 status-bar 应渲染");
        // 贴边直角四处。
        assert!(
            sb.origin.x.as_f32() <= 0.5,
            "侧栏左缘应贴窗（直角），sb={sb:?}"
        );
        assert!(
            (main.right().as_f32() - win_w).abs() < 1.0,
            "正文块右缘应贴窗（直角），main={main:?}"
        );
        assert!(
            st.origin.x.as_f32() <= 0.5,
            "状态栏左缘应贴窗（直角），st={st:?}"
        );
        assert!(
            (st.right().as_f32() - win_w).abs() < 1.0,
            "状态栏右缘应贴窗（直角），st={st:?}"
        );
        assert!(
            (st.bottom().as_f32() - win_h).abs() < 1.0,
            "状态栏底缘应贴窗（直角），st={st:?}"
        );
        // 无缝直连（零间距）：侧栏右缘 → 正文块左缘、正文块顶 → 选项卡栏底、
        // 正文块底 → 状态栏顶。
        let seam_sb_main = main.origin.x.as_f32() - sb.right().as_f32();
        assert!(
            (seam_sb_main).abs() < 1.5,
            "侧栏↔正文应无缝直连（无间距），实际={seam_sb_main}"
        );
        let seam_tb_main = main.origin.y.as_f32() - tb.bottom().as_f32();
        assert!(
            (seam_tb_main).abs() < 1.5,
            "正文↔选项卡栏应无缝直连（无间距），实际={seam_tb_main}"
        );
        let seam_main_st = st.origin.y.as_f32() - main.bottom().as_f32();
        assert!(
            (seam_main_st).abs() < 1.5,
            "正文↔状态栏应无缝直连（无间距），实际={seam_main_st}"
        );
        // 面板收起（默认）：无右缘调宽手柄，也无旧 sidebar-gap 空间隔元素。
        assert!(
            cx.debug_bounds("sidebar-resize").is_none(),
            "面板收起不应有无右缘调宽手柄"
        );
        assert!(
            cx.debug_bounds("sidebar-gap").is_none(),
            "无缝直连后不应再有 sidebar-gap 空间隔元素"
        );

        // —— 面板展开：侧栏右缘调宽手柄渲染（内嵌细线，非分隔带）——
        cx.update(|_w, cx| {
            app.update(
                cx,
                |app, cx| app.toggle_sidebar_view(shell::app::SidebarView::Toc, cx),
            );
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert!(
            cx.debug_bounds("sidebar-resize").is_some(),
            "面板展开时侧栏右缘应有调宽手柄 sidebar-resize"
        );
        assert!(
            cx.debug_bounds("sidebar-gap").is_none(),
            "面板展开也不应有 sidebar-gap 空间隔元素"
        );

        // —— 整体收起：内容区包裹层与旧间距元素都消失 ——
        cx.update(|_w, cx| app.update(cx, |app, cx| app.toggle_sidebar(cx)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert!(
            cx.debug_bounds("app-body-with-sidebar").is_none(),
            "整体收起后内容区包裹层不应渲染"
        );
        assert!(
            cx.debug_bounds("sidebar-gap").is_none(),
            "整体收起后不应有 sidebar-gap"
        );
    }

    /// 零选项卡欢迎页也住在正文卡里（`app-main-card`），卡片化不破坏欢迎页布局。
    #[gpui::test]
    async fn welcome_page_stays_in_main_card(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app_zero_tabs(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let _ = app;
        assert!(
            cx.debug_bounds("app-main-card").is_some(),
            "零 tab 欢迎页应仍在正文卡内"
        );
        assert!(
            cx.debug_bounds("app-empty-body").is_some(),
            "欢迎页主体 app-empty-body 应渲染"
        );
        assert!(
            cx.debug_bounds("editor-area").is_none(),
            "零 tab 无编辑区（回归）"
        );
    }

    // ---------------------------------------------------------------------
    // 命令面板闭环：quick open 模糊文件检索（Ctrl+P）
    // ---------------------------------------------------------------------

    use shell::app::{
        quick_open_collect, quick_open_collect_cancellable, QUICK_OPEN_MAX_FILE_BYTES,
        QUICK_OPEN_MAX_FILES,
    };

    /// 测试辅助：泵后台 quick open 扫描直到完成（轮询上限内未完成 → panic 防死循环）。
    fn qo_wait_scan(app: &gpui::Entity<EditorApp>, cx: &mut VisualTestContext) {
        for _ in 0..600 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            cx.run_until_parked();
            let done = cx.update(|_w, cx| {
                app.read(cx)
                    .palette
                    .as_ref()
                    .map(|p| !p.read(cx).scanning())
                    .unwrap_or(true)
            });
            if done {
                return;
            }
        }
        panic!("quick open 扫描未在轮询上限内完成");
    }

    /// quick open：无打开文件夹 → 面板提示「请先打开文件夹…」，仍列出已打开文件与
    /// 「打开文件…」入口；不触发后台扫描（scanning 恒 false）。
    #[gpui::test]
    async fn quick_open_no_folder_shows_notice(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 确保无已打开文件夹（K8：真实 config 可能带 restored folder）。
        cx.update(|_w, cx| {
            app.update(cx, |a, _| a.sidebar.files.set_root(None));
        });
        let pa = std::env::temp_dir().join(format!("gpui-qq-a-{}.txt", std::process::id()));
        std::fs::write(&pa, "A").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(pa.to_str().unwrap(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        let (mode, notice, scanning, n, has_dialog) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            let mut has_dialog = false;
            for i in 0..p.visible_len() {
                if p.visible_label(i) == Some("打开文件…") {
                    has_dialog = true;
                }
            }
            (
                p.mode(),
                p.notice().to_string(),
                p.scanning(),
                p.visible_len(),
                has_dialog,
            )
        });
        assert_eq!(mode, ui::palette::PaletteMode::Files);
        assert!(
            notice.contains("请先打开文件夹"),
            "无文件夹应提示「请先打开文件夹…」，实际 {notice:?}"
        );
        assert!(!scanning, "无文件夹不应触发后台扫描");
        assert!(n >= 2, "应列出已打开文件 + 打开文件…入口，实际 {n}");
        assert!(has_dialog, "应保留「打开文件…」入口");
        let _ = std::fs::remove_file(&pa);
    }

    /// quick open：递归检索 + 跳过清单 + 路径兜底模糊 + 回车直接打开。
    /// 目录结构：a_top.rs / sub/b_nested.md / sub/deep/c_leaf.txt，
    /// 跳过 target/skip_rs / .git/x.rs / node_modules/y.rs / pic.png / huge.txt(>5MB)。
    #[gpui::test]
    async fn quick_open_scan_filter_and_open(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let base = std::env::temp_dir().join(format!("gpui-qq-dir-{}", std::process::id()));
        let sub = base.join("sub");
        let deep = sub.join("deep");
        let target = base.join("target");
        let git = base.join(".git");
        let nm = base.join("node_modules");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        std::fs::create_dir_all(&nm).unwrap();
        std::fs::write(base.join("a_top.rs"), "fn a() {}").unwrap();
        std::fs::write(sub.join("b_nested.md"), "# B").unwrap();
        std::fs::write(deep.join("c_leaf.txt"), "c").unwrap();
        std::fs::write(target.join("skip_me.rs"), "fn skip() {}").unwrap();
        std::fs::write(git.join("x.rs"), "fn x() {}").unwrap();
        std::fs::write(nm.join("y.rs"), "fn y() {}").unwrap();
        std::fs::write(base.join("pic.png"), [0u8; 8]).unwrap();
        std::fs::write(
            base.join("huge.txt"),
            vec![b'x'; (QUICK_OPEN_MAX_FILE_BYTES as usize) + 1024],
        )
        .unwrap();

        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(base.clone(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 关掉侧边栏展开并不影响 quick open（根已设好即可）。
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        // 小目录在调度内即可扫完——不做「瞬时 scanning==true」竞态断言（headless 下
        // 不保证可观察到）；空态文案区分由 `ui::palette::files_empty_text` 单测覆盖。
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        qo_wait_scan(&app, cx);
        assert!(
            cx.update(|_w, cx| !palette.read(cx).scanning()),
            "扫描完成后 scanning 应复位"
        );

        // 递归命中：过滤 b_nested → 只应命中 sub/b_nested.md（basename 前缀）。
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("b_nested", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (len, label, detail) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            (
                p.visible_len(),
                p.visible_label(0).map(str::to_string),
                p.visible_detail(0).map(str::to_string),
            )
        });
        assert_eq!(len, 1, "递归命中 b_nested 应唯一，实际 {len}");
        assert_eq!(label.as_deref(), Some("b_nested.md"), "label 应为文件名");
        assert!(
            detail.as_deref().unwrap_or("").contains("sub"),
            "detail 应为相对路径，实际 {detail:?}"
        );

        // 跳过清单验证：这些名字在任何过滤下都不出现。
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("skip_me", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette.read(cx).visible_len()),
            0,
            "target/ 下的文件应被跳过清单排除"
        );
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("pic", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette.read(cx).visible_len()),
            0,
            "二进制扩展名应被跳过"
        );
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("huge", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette.read(cx).visible_len()),
            0,
            "超大文件应被跳过"
        );

        // 路径兜底模糊：query「deep」只命中相对路径 sub/deep/c_leaf.txt（basename 无 deep）。
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("deep", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (len_d, label_d) = cx.update(|_w, cx| {
            let p = palette.read(cx);
            (p.visible_len(), p.visible_label(0).map(str::to_string))
        });
        assert_eq!(len_d, 1, "路径兜底应命中 c_leaf，实际 {len_d}");
        assert_eq!(label_d.as_deref(), Some("c_leaf.txt"));

        // 回车打开候选 → 复用 file_ops 打开（新选项卡），面板关闭。
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("a_top", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.simulate_keystrokes("enter");
        for _ in 0..6 {
            cx.run_until_parked();
        }
        let (closed, opened_path) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let has = a
                .model.borrow().tabs
                .iter()
                .any(|t| t.payload.file_path.as_deref() == Some(base.join("a_top.rs").as_path()));
            (a.palette.is_none(), has)
        });
        assert!(closed, "回车打开候选后面板应关闭");
        assert!(opened_path, "应复用 file_ops 打开 a_top.rs");

        // 已打开文件不重复列为候选：重开 Ctrl+P 过滤 a_top → 只应有 1 行（已打开条目，
        // 不叠加同名候选）。
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        let palette2 = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        qo_wait_scan(&app, cx);
        cx.update(|window, cx| {
            let input = palette2.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("a_top", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let deduped = cx.update(|_w, cx| palette2.read(cx).visible_len());
        assert_eq!(deduped, 1, "已打开文件不得重复列为候选，实际 {deduped}");
        cx.simulate_keystrokes("escape");
        for _ in 0..3 {
            cx.run_until_parked();
        }

        std::fs::remove_dir_all(&base).ok();
    }

    /// quick open：换工作区 → 代际丢弃，不串库（旧根文件不再出现）。
    #[gpui::test]
    async fn quick_open_generation_discards_on_folder_switch(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir_a = std::env::temp_dir().join(format!("gpui-qq-ga-{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("gpui-qq-gb-{}", std::process::id()));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("a_only.rs"), "a").unwrap();
        std::fs::write(dir_b.join("b_only.rs"), "b").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_a.clone(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        // 旧根可命中。
        cx.update(|window, cx| {
            let p = app.read(cx).palette.as_ref().unwrap().clone();
            let input = p.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("a_only", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| app
                .read(cx)
                .palette
                .as_ref()
                .unwrap()
                .read(cx)
                .visible_len()),
            1,
            "旧根 a_only 应命中"
        );
        // Esc → 换另一个工作区 → 再 Ctrl+P：只出新根文件，旧根不复现（代际丢弃）。
        cx.simulate_keystrokes("escape");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_b.clone(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        cx.update(|window, cx| {
            let p = app.read(cx).palette.as_ref().unwrap().clone();
            let input = p.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("b_only", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let (hits_b, hits_a) = cx.update(|_w, cx| {
            let p = app.read(cx).palette.as_ref().unwrap().read(cx);
            let mut hb = 0;
            let mut ha = 0;
            for i in 0..p.visible_len() {
                if p.visible_label(i) == Some("b_only.rs") {
                    hb += 1;
                }
                if p.visible_label(i) == Some("a_only.rs") {
                    ha += 1;
                }
            }
            (hb, ha)
        });
        assert_eq!(hits_b, 1, "新根 b_only 应命中");
        assert_eq!(hits_a, 0, "换根后旧根 a_only 不得残留（代际丢弃）");
        std::fs::remove_dir_all(&dir_a).ok();
        std::fs::remove_dir_all(&dir_b).ok();
    }

    /// C2 判别式（真实 in-flight）：dispatch 打开即同步持令牌且 `scanning=true`；toggle
    /// 关闭 cancel 真实令牌；完成 Done 清令牌；换根时取消并把开着（scanning=true）的
    /// palette 关闭（不卡「正在扫描…」），重开新根正常重扫。
    #[gpui::test]
    async fn quick_open_real_inflight_cancel_and_root_change_closes_palette(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir_a = std::env::temp_dir().join(format!("gpui-qq-ra-{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("gpui-qq-rb-{}", std::process::id()));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("a_only.rs"), "a").unwrap();
        std::fs::write(dir_b.join("b_only.rs"), "b").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_a.clone(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();

        // ① 打开即同步进入扫描态并持真实令牌；toggle 关闭（同步）→ cancel 真实令牌。
        // 不经 `cx.dispatch_action`（其末尾会 run_until_parked 让 scan 完成清令牌），
        // 直接同步派发 action 后立刻读模型（真实 in-flight 态）。
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(QuickOpenFile), cx);
        });
        let (tok1, scanning1) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let tok = a.model.borrow().quick_open_cancel.clone();
            let scanning = a
                .palette
                .as_ref()
                .is_some_and(|p| p.read(cx).scanning());
            (tok, scanning)
        });
        let tok1 = tok1.expect("打开面板发起 quick open 扫描应持有令牌");
        assert!(scanning1, "发起扫描后 palette 应处于 scanning=true");
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(QuickOpenFile), cx); // toggle 关闭（同步）
        });
        assert!(tok1.is_cancelled(), "关闭面板应 cancel 真实在途 quick open 令牌");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert!(tok1.is_cancelled(), "关闭面板应 cancel 真实在途 quick open 令牌");
        let closed = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.palette.is_none(), a.model.borrow().quick_open_cancel.is_some())
        });
        assert!(closed.0, "toggle 后面板应关闭");
        assert!(!closed.1, "关闭取消后令牌槽应清空");

        // ② 重开 → 正常扫描完成（scanning 复位），Done 后令牌槽清空。
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        let after_done = cx.update(|_w, cx| {
            let a = app.read(cx);
            (
                a.palette
                    .as_ref()
                    .is_some_and(|p| p.read(cx).scanning()),
                a.model.borrow().quick_open_cancel.is_some(),
            )
        });
        assert!(!after_done.0, "扫描完成后 scanning 应复位");
        assert!(!after_done.1, "扫描完成应用结果后应清空令牌槽");
        cx.dispatch_action(QuickOpenFile); // 关掉（toggle）
        for _ in 0..3 {
            cx.run_until_parked();
        }

        // ③ 重新打开（scanning=true 真实在途）时换根 → 取消令牌 + 关闭面板（不卡
        //    「正在扫描…」）+ 推进代际；随后重开新根正常扫出 b_only。
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(QuickOpenFile), cx);
        });
        let (tok2, scanning2, gen_before) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let tok = a.model.borrow().quick_open_cancel.clone();
            let scanning = a
                .palette
                .as_ref()
                .is_some_and(|p| p.read(cx).scanning());
            let generation = a.model.borrow().quick_open_gen;
            (tok, scanning, generation)
        });
        let tok2 = tok2.expect("重开扫描应持有新令牌");
        assert!(scanning2, "重开扫描应处于 scanning=true");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_b.clone(), window, cx));
        });
        assert!(tok2.is_cancelled(), "换根应 cancel 真实在途 quick open 令牌");
        let after_root = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            (
                a.palette.is_none(),
                m.quick_open_cancel.is_some(),
                m.quick_open_gen,
            )
        });
        assert!(after_root.0, "换根时开着的 palette 应关闭（不卡正在扫描…）");
        assert!(!after_root.1, "换根取消后令牌槽应清空");
        assert_ne!(after_root.2, gen_before, "换根应推进 quick_open_gen");
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        let palette_b = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        cx.update(|window, cx| {
            let input = palette_b.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("b_only", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette_b.read(cx).visible_len()),
            1,
            "换根重开应命中新根 b_only"
        );
        assert!(
            cx.update(|_w, cx| app.read(cx).model.borrow().quick_open_cancel.is_none()),
            "新根扫描 Done 后令牌槽应清空"
        );
        cx.dispatch_action(QuickOpenFile); // 收尾关闭
        for _ in 0..3 {
            cx.run_until_parked();
        }
        std::fs::remove_dir_all(&dir_a).ok();
        std::fs::remove_dir_all(&dir_b).ok();
    }

    /// quick open 纯函数：候选上限 500 截断；黑名单扩展名 / 超大 / 黑名单目录不入候选。
    #[test]
    fn quick_open_collect_caps_and_skip_list() {
        let base = std::env::temp_dir().join(format!("gpui-qq-unit-{}", std::process::id()));
        let sub = base.join("sub");
        let target = base.join("target");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        // 500 个候选 + 超上限若干。
        for i in 0..530 {
            std::fs::write(sub.join(format!("f{i:04}.txt")), "x").unwrap();
        }
        std::fs::write(base.join("pic.png"), [0u8; 4]).unwrap();
        std::fs::write(base.join("big.bin"), [0u8; 4]).unwrap();
        std::fs::write(
            base.join("huge.txt"),
            vec![b'x'; (QUICK_OPEN_MAX_FILE_BYTES as usize) + 1],
        )
        .unwrap();
        std::fs::write(target.join("skip_me.rs"), "fn s() {}").unwrap();
        let sess = std::env::temp_dir().join("gpui-qq-session");

        let mut out = Vec::new();
        quick_open_collect(&base, &sess, &mut out);
        assert_eq!(out.len(), QUICK_OPEN_MAX_FILES, "候选应截断到 500");
        assert!(
            out.iter().all(|(p, _)| p != &base.join("pic.png")
                && p != &base.join("big.bin")
                && p != &base.join("huge.txt")
                && p != &target.join("skip_me.rs")),
            "二进制/超大/黑名单目录文件不得入候选"
        );
        // 全部候选都在 base 根下（相对路径非空）。
        assert!(out.iter().all(|(_, rel)| !rel.is_empty()));
        // 目录读失败不 panic：传给不存在的根。
        let mut out2 = Vec::new();
        quick_open_collect(&base.join("不存在"), &sess, &mut out2);
        assert!(out2.is_empty(), "不存在的根应空返回不 panic");
        std::fs::remove_dir_all(&base).ok();
    }

    /// C2：cancellable 版预取消立即空返回；未取消与旧 3 参 wrapper 结果一致（对照组）。
    #[test]
    fn quick_open_collect_cancellable_pre_cancel_and_control() {
        let base = std::env::temp_dir().join(format!("gpui-qq-cancel-{}", std::process::id()));
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.txt"), "a").unwrap();
        std::fs::write(base.join("sub/b.txt"), "b").unwrap();
        std::fs::write(base.join("skip.png"), [0u8; 4]).unwrap();
        let sess = std::env::temp_dir().join("gpui-qq-session-cancel");

        let cancel = shell_scan::ScanCancel::new();
        cancel.cancel();
        let mut cancelled_out = Vec::new();
        quick_open_collect_cancellable(&base, &sess, &mut cancelled_out, &cancel);
        assert!(cancelled_out.is_empty(), "预取消应立即早退、零候选");

        let mut legacy = Vec::new();
        quick_open_collect(&base, &sess, &mut legacy);
        let mut control = Vec::new();
        quick_open_collect_cancellable(&base, &sess, &mut control, &shell_scan::ScanCancel::new());
        assert_eq!(control.len(), 2, "对照：应收集 a.txt + sub/b.txt");
        assert_eq!(
            legacy.iter().map(|(p, _)| p).collect::<Vec<_>>(),
            control.iter().map(|(p, _)| p).collect::<Vec<_>>(),
            "旧 3 参 API 与新 cancellable 对照结果一致"
        );
        assert!(
            !control.iter().any(|(p, _)| p.ends_with("skip.png")),
            "跳过清单语义保持"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// C2：quick open 取消触发点——Esc/关闭（DismissEvent）、关闭 action（toggle）、换根
    /// 均 cancel 旧令牌并清令牌槽；重开/换根后可正常重扫出候选（旧根结果不残留）。
    #[gpui::test]
    async fn quick_open_cancel_on_close_and_folder_switch(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir_a = std::env::temp_dir().join(format!("gpui-qq-ca-{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("gpui-qq-cb-{}", std::process::id()));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("a_only.rs"), "a").unwrap();
        std::fs::write(dir_b.join("b_only.rs"), "b").unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_a.clone(), window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);

        // ① Esc（DismissEvent）→ cancel 在途令牌 + 清令牌槽。
        let c_esc = cx.update(|_w, cx| {
            let cancel = shell_scan::ScanCancel::new();
            app.read(cx).model.borrow_mut().quick_open_cancel = Some(cancel.clone());
            cancel
        });
        cx.simulate_keystrokes("escape");
        for _ in 0..4 {
            cx.run_until_parked();
        }
        assert!(c_esc.is_cancelled(), "Esc 关面板应 cancel 在途 quick open 令牌");
        let (closed, tok_after_esc) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.palette.is_none(), a.model.borrow().quick_open_cancel.is_some())
        });
        assert!(closed, "Esc 后面板应关闭");
        assert!(!tok_after_esc, "关面板后令牌槽应清空");

        // ② 重开可重扫；再按 Ctrl+P（toggle close）→ cancel 在途令牌。
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        let palette = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        cx.update(|window, cx| {
            let input = palette.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("a_only", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette.read(cx).visible_len()),
            1,
            "重开面板后应能重新扫描并命中 a_only"
        );
        let c_toggle = cx.update(|_w, cx| {
            let cancel = shell_scan::ScanCancel::new();
            app.read(cx).model.borrow_mut().quick_open_cancel = Some(cancel.clone());
            cancel
        });
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..4 {
            cx.run_until_parked();
        }
        assert!(c_toggle.is_cancelled(), "toggle 关闭面板应 cancel 在途 quick open 令牌");
        assert!(
            cx.update(|_w, cx| app.read(cx).palette.is_none()),
            "toggle 后面板应关闭"
        );
        for _ in 0..3 {
            cx.run_until_parked();
        }

        // ③ 换根（open_folder_path）→ cancel quick open 令牌；新根重扫只出新根文件。
        let (c_root, gen_before) = cx.update(|_w, cx| {
            let cancel = shell_scan::ScanCancel::new();
            let mut m = app.read(cx).model.borrow_mut();
            m.quick_open_cancel = Some(cancel.clone());
            let g = m.quick_open_gen;
            (cancel, g)
        });
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir_b.clone(), window, cx));
        });
        assert!(c_root.is_cancelled(), "换根应 cancel 在途 quick open 令牌");
        let (tok_root, gen_after) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            (m.quick_open_cancel.is_some(), m.quick_open_gen)
        });
        assert!(!tok_root, "换根取消后令牌槽应清空");
        assert_ne!(gen_after, gen_before, "换根应推进 quick_open_gen 防迟到块");
        cx.dispatch_action(QuickOpenFile);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        qo_wait_scan(&app, cx);
        let palette_b = cx.update(|_w, cx| app.read(cx).palette.as_ref().unwrap().clone());
        cx.update(|window, cx| {
            let input = palette_b.read(cx).input_entity();
            input.update(cx, |s, cx| s.set_value("b_only", window, cx));
        });
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(
            cx.update(|_w, cx| palette_b.read(cx).visible_len()),
            1,
            "换根重开应只命中新根 b_only"
        );
        cx.simulate_keystrokes("escape");
        for _ in 0..3 {
            cx.run_until_parked();
        }
        std::fs::remove_dir_all(&dir_a).ok();
        std::fs::remove_dir_all(&dir_b).ok();
    }

    /// 面板/浮层 deferred 渲染收敛泵帧。
    fn palette_pump(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            cx.run_until_parked();
        }
    }

    /// 在 `pos` 派发一次像素滚轮并泵帧（deferred 浮层/滚动容器重排落位）。
    fn palette_wheel(cx: &mut VisualTestContext, pos: gpui::Point<gpui::Pixels>, dx: f32, dy: f32) {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::Point::new(px(dx), px(dy))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        palette_pump(cx);
    }

    /// 滚轮不穿透（命令面板）：列表内滚轮只滚自身（offset 变）、编辑器不变；滚到
    /// max_offset 边界追加滚轮、鼠标在查询框（非滚动区）上滚均不穿透；Esc 关闭后
    /// 编辑器竖向滚轮恢复。
    #[gpui::test]
    async fn palette_wheel_does_not_penetrate_editor(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(700.), px(600.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join(format!("palette-wheel-long-{}.rs", std::process::id()));
        let mut text = String::new();
        for i in 0..400 {
            text.push_str(&format!("let l{i} = {i};\n"));
        }
        std::fs::write(&f, &text).unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(f.to_str().unwrap(), window, cx));
        });
        palette_pump(cx);
        let editor = cx.update(|_w, cx| {
            let a = app.read(cx);
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .editor
                .clone()
        });
        cx.update(|window, cx| {
            let fh = app.read(cx).editor_focus_handle(cx);
            window.focus(&fh, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleCommandPalette);
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let palette = cx.update(|_w, cx| {
            app.read(cx).palette.clone().expect("命令面板应在场")
        });
        let offset = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| palette.read(cx).scroll_handle().offset().y.as_f32())
        };
        let max_off = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| palette.read(cx).scroll_handle().max_offset().y.as_f32())
        };
        let desired = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| editor.read(cx).test_desired_scroll_px())
        };
        let scroll = cx
            .debug_bounds("command-palette-scroll")
            .expect("列表滚动容器应渲染");
        let max_y = max_off(cx);
        assert!(max_y > 1.0, "夹具前提：命令面板列表应溢出可滚（max={max_y}）");
        let ed_before = desired(cx);
        assert_eq!(ed_before, 0.0, "初始编辑器在顶部");
        let o0 = offset(cx);
        palette_wheel(cx, scroll.center(), 0.0, -120.0);
        let o1 = offset(cx);
        assert!(o1 < o0 - 1.0, "面板列表内滚轮应滚自身（{o0:.0} → {o1:.0}）");
        assert_eq!(desired(cx), ed_before, "命令面板列表内滚轮不得穿透编辑器");

        // 边界档。
        palette_wheel(cx, scroll.center(), 0.0, -100_000.0);
        let max_now = max_off(cx);
        let bound = offset(cx);
        assert!(
            (bound + max_now).abs() <= 2.0,
            "应滚到 max_offset 边界（offset={bound:.1}, max=-{max_now:.1}）"
        );
        palette_wheel(cx, scroll.center(), 0.0, -120.0);
        assert_eq!(desired(cx), ed_before, "边界追加滚轮也不得穿透编辑器");

        // 查询框（非滚动区）上滚轮。
        let query = cx
            .debug_bounds("command-palette-query")
            .expect("查询框应渲染");
        let oq = offset(cx);
        palette_wheel(cx, query.center(), 0.0, -120.0);
        assert_eq!(desired(cx), ed_before, "鼠标在面板查询框上滚轮不得穿透编辑器");
        assert!(
            (offset(cx) - oq).abs() <= 1.0,
            "查询框非滚动区，面板列表不应滚动"
        );

        // 关闭后编辑器滚轮恢复。
        cx.simulate_keystrokes("escape");
        palette_pump(cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).palette.is_none()),
            "Esc 应关闭命令面板"
        );
        let eb = cx.debug_bounds("code-editor").expect("编辑区应渲染");
        let before_v = desired(cx);
        palette_wheel(cx, eb.center(), 0.0, -120.0);
        assert!(
            desired(cx) > before_v + 1.0,
            "关闭面板后竖向滚轮应恢复滚编辑器（{before_v:.0} → {:.0}）",
            desired(cx)
        );
        let _ = std::fs::remove_file(&f);
    }

    /// 命令面板行 debug selector（`debug_bounds` 要求 `&'static str`；测试内一次性泄漏）。
    fn palette_row_selector(i: usize) -> &'static str {
        Box::leak(format!("command-palette-item-{i}").into_boxed_str())
    }

    /// 当前帧实际物化（paint 且记 debug bounds）的命令面板行数。
    fn palette_rendered_row_count(cx: &mut VisualTestContext, visible_len: usize) -> usize {
        (0..visible_len)
            .filter(|i| cx.debug_bounds(palette_row_selector(*i)).is_some())
            .count()
    }

    /// 打开文件快选并注入 500 个等高合成候选（`VUICK_TEST` 工作区根置空避免后台扫描）。
    fn palette_open_with_500_files(
        app: &Entity<EditorApp>,
        cx: &mut VisualTestContext,
        activated: Rc<std::cell::Cell<Option<usize>>>,
    ) -> Entity<ui::palette::CommandPalette> {
        cx.update(|_, cx| app.update(cx, |a, _| a.sidebar.files.set_root(None)));
        palette_pump(cx);
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpenFile);
        palette_pump(cx);
        let palette = cx.update(|_, cx| app.read(cx).palette.clone().expect("文件快选应打开"));
        let items: Vec<ui::palette::PaletteItem> = (0..500usize)
            .map(|i| {
                let activated = activated.clone();
                ui::palette::PaletteItem::new(
                    format!("file-{i:04}.rs"),
                    format!("src/mod{}/file_{i}.rs", i % 20),
                    "",
                    move |_, _| activated.set(Some(i)),
                )
            })
            .collect();
        cx.update(|_, cx| {
            palette.update(cx, |p, cx| {
                p.set_items(items);
                cx.notify();
            });
        });
        palette_pump(cx);
        palette
    }

    /// 虚拟化判别式（红→绿）：500 项仅物化可视带+缓冲行（非 500），
    /// 总滚动量程保持等高全量口径，滚到底后底部行可点击激活到全局正确 index。
    #[gpui::test]
    async fn palette_virtualizes_large_file_list_and_click_maps_global_index(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        let visible = cx.update(|_, cx| palette.read(cx).visible_len());
        assert_eq!(visible, 500, "500 个候选应全部匹配空查询");

        let scroll_bounds = cx
            .debug_bounds("command-palette-scroll")
            .expect("滚动容器应渲染");
        let viewport_h = scroll_bounds.size.height.as_f32();
        let rendered = palette_rendered_row_count(cx, 500);
        // 可视行数（按 31px 节距估算、留 2 行边界误差）+ 上下缓冲 4×2 + 装配余量。
        let viewport_rows = (viewport_h / 31.0).ceil() as usize + 2;
        let max_expected = viewport_rows + 2 * 4 + 8;
        assert!(
            rendered <= max_expected,
            "500 项应虚拟化：物化行数 {rendered} 应 ≤ 可视行数+缓冲 {max_expected}\
             （visible={visible}, viewport_h={viewport_h:.1}）"
        );
        assert!(
            rendered < 100,
            "不得全量物化 500 行：rendered={rendered}"
        );

        // 总高 = N×30 + (N-1)×1 gap + 上下 padding 8（与原全量口径一致）。
        let max_off = cx.update(|_, cx| {
            palette
                .read(cx)
                .scroll_handle()
                .max_offset()
                .y
                .as_f32()
        });
        let content_h = viewport_h + max_off;
        let expect_h = 500.0 * 31.0 - 1.0 + 8.0;
        assert!(
            (content_h - expect_h).abs() <= 6.0,
            "总滚动高度应与等高全量一致：content_h={content_h:.1} expect={expect_h:.1}"
        );

        // 滚到底：底部行应物化、可点击并映射回全局 index 499。
        palette_wheel(cx, scroll_bounds.center(), 0.0, -100_000.0);
        let rendered_bottom = palette_rendered_row_count(cx, 500);
        assert!(
            rendered_bottom <= max_expected,
            "滚动后仍应只物化可视带：rendered={rendered_bottom} ≤ {max_expected}"
        );
        let bottom = cx
            .debug_bounds(palette_row_selector(499))
            .expect("滚到底后末行 command-palette-item-499 应物化可见");
        cx.simulate_click(bottom.center(), Default::default());
        palette_pump(cx);
        assert_eq!(
            activated.get(),
            Some(499),
            "点击末行应激活全局第 499 项（行索引不得错位）"
        );
        assert!(
            cx.update(|_, cx| app.read(cx).palette.is_none()),
            "激活后面板应关闭"
        );
    }

    /// 虚拟化下键盘导航：选中项带外时自动滚入可视区（offset 变、目标行物化），
    /// Enter 仍激活过滤后该行的真实条目（过滤映射非恒等）。
    #[gpui::test]
    async fn palette_virtualized_keyboard_nav_scrolls_and_enter_activates_selected(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        let input = cx.update(|_, cx| palette.read(cx).input_entity());
        cx.update(|window, cx| {
            input.update(cx, |s, cx| s.set_value("mod1", window, cx));
        });
        palette_pump(cx);
        let visible = cx.update(|_, cx| palette.read(cx).visible_len());
        assert!(visible > 100, "mod1 应匹配超过 100 项以触发虚拟化，实际={visible}");
        let offset0 = cx.update(|_, cx| palette.read(cx).scroll_handle().offset().y.as_f32());
        assert_eq!(offset0, 0.0, "过滤后滚动应复位到顶部");

        // 连续 ↓ 35 次，选中行越出首屏可视带。
        let keys = vec!["down"; 35].join(" ");
        cx.simulate_keystrokes(&keys);
        palette_pump(cx);
        let selected = cx.update(|_, cx| palette.read(cx).selected());
        assert_eq!(selected, Some(35), "35 次 ↓ 应选中第 35 行");
        let offset1 = cx.update(|_, cx| palette.read(cx).scroll_handle().offset().y.as_f32());
        assert!(
            offset1 < offset0 - 1.0,
            "键盘导航选中带外行应自动滚入可视区：offset {offset0:.1} → {offset1:.1}"
        );
        assert!(
            cx.debug_bounds(palette_row_selector(35)).is_some(),
            "自动滚动后选中行 command-palette-item-35 应物化可见"
        );

        // 过滤顺序与 items 顺序不同：按选中行 label 反推原始 item index。
        let label = cx
            .update(|_, cx| palette.read(cx).visible_label(35).map(str::to_string))
            .expect("选中行应有 label");
        let item_ix: usize = label
            .trim_start_matches("file-")
            .trim_end_matches(".rs")
            .parse()
            .expect("label 格式应可反推 item index");
        cx.simulate_keystrokes("enter");
        palette_pump(cx);
        assert_eq!(
            activated.get(),
            Some(item_ix),
            "Enter 应激活过滤后选中行对应条目（label={label}）"
        );
        assert!(
            cx.update(|_, cx| app.read(cx).palette.is_none()),
            "激活后面板应关闭"
        );
    }

    /// 被动行 + 容器级命中判别式（hover 路径）：鼠标跨行移动由面板列表容器坐标映射
    /// 行号更新 selected；移到列表外（查询框）清 hover 选中；键盘改选其它行后移出列表
    /// 不得误清键盘选中（复刻原每行 on_hover(true/false) 语义）；行 debug_selector 保留。
    #[gpui::test]
    async fn palette_container_hover_maps_rows_and_leave_semantics(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|window, cx| {
            let f = app.read(cx).editor_focus_handle(cx);
            window.focus(&f, cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleCommandPalette);
        palette_pump(cx);
        let palette = cx.update(|_, cx| app.read(cx).palette.clone().expect("面板应打开"));
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(0),
            "初始选中首行"
        );

        let row1 = cx
            .debug_bounds(palette_row_selector(1))
            .expect("第 1 行 debug_selector 应仍在（被动行无 id 仍记录）")
            .center();
        let row3 = cx
            .debug_bounds(palette_row_selector(3))
            .expect("第 3 行应在场")
            .center();
        cx.simulate_mouse_move(row1, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(1),
            "容器命中应把 hover 行 1 设为 selected"
        );
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).prev_selected()),
            Some(0),
            "selected 0→1 时旧行 0 应记入 prev_selected（保留淡出弹簧）"
        );
        cx.simulate_mouse_move(row3, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(3),
            "跨行移动应更新 selected 到行 3"
        );
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).prev_selected()),
            Some(1),
            "selected 1→3 时 prev_selected 应更新为 1（仅上一行淡出）"
        );

        // 移到查询框（列表容器外）→ 离开 hover 行 3，selected 清 None。
        let query = cx
            .debug_bounds("command-palette-query")
            .expect("查询框应渲染")
            .center();
        cx.simulate_mouse_move(query, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            None,
            "离开列表应清 hover 选中（与原行 on_hover(false) 一致）"
        );
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).prev_selected()),
            Some(3),
            "selected 清 None 时旧选中行 3 应记入 prev_selected 完成淡出"
        );

        // 悬停行 2 → 键盘 ↓ 改选行 3 → 移出列表不得清键盘选中。
        let row2 = cx
            .debug_bounds(palette_row_selector(2))
            .expect("第 2 行应在场")
            .center();
        cx.simulate_mouse_move(row2, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(2),
            "hover 行 2 应选中行 2"
        );
        cx.simulate_keystrokes("down");
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(3),
            "↓ 应从 hover 选中行 2 移到行 3"
        );
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).prev_selected()),
            Some(2),
            "键盘 2→3 时 prev_selected 应为 2"
        );
        cx.simulate_mouse_move(query, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(3),
            "鼠标移出时 selected 已是键盘所选行 3，不得被 hover 清理误清"
        );

        // 收尾关闭。
        cx.simulate_keystrokes("escape");
        palette_pump(cx);
        assert!(cx.update(|_, cx| app.read(cx).palette.is_none()), "Esc 应关闭面板");
    }

    /// 被动行 + 容器级命中判别式（click 路径）：键盘先选中行 3 后直接点击行 1，
    /// 容器点击映射必须激活被点击的全局行 1（而非当前 selected 行）。
    #[gpui::test]
    async fn palette_click_activates_clicked_row_after_keyboard_move(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        cx.simulate_keystrokes("down down down");
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(3),
            "键盘 3 次 ↓ 应选中行 3"
        );
        let row1 = cx
            .debug_bounds(palette_row_selector(1))
            .expect("行 1 应物化可见")
            .center();
        cx.simulate_click(row1, Default::default());
        palette_pump(cx);
        assert_eq!(
            activated.get(),
            Some(1),
            "点击行 1 应激活全局下标 1（不取当前 selected=3）"
        );
        assert!(
            cx.update(|_, cx| app.read(cx).palette.is_none()),
            "激活后面板应关闭"
        );
    }

    /// P1-2 判别式：鼠标落在某行后**静止不动**，仅用滚轮滚动列表（含滚到底），
    /// selected 必须跟随指针下新行（旧行滚出带外不得滞留选中）；随后 Enter 激活
    /// 指针下新行而非旧行。
    #[gpui::test]
    async fn palette_scroll_follows_stationary_pointer_selection(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        let pointer = cx
            .debug_bounds(palette_row_selector(2))
            .expect("行 2 应物化可见")
            .center();
        cx.simulate_mouse_move(pointer, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(2),
            "悬停行 2 应选中行 2"
        );
        let row_under_pointer = |cx: &mut VisualTestContext| -> Option<usize> {
            (0..500usize).find(|i| {
                cx.debug_bounds(palette_row_selector(*i))
                    .is_some_and(|b| b.contains(&pointer))
            })
        };

        // 指针静止、滚轮向下滚 120px：指针下换成新行，selected 必须同步跟随。
        palette_wheel(cx, pointer, 0.0, -120.0);
        let expected_mid = row_under_pointer(cx).expect("滚动后指针下应有物化行");
        assert_ne!(expected_mid, 2, "滚轮后指针下应换成另一行");
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(expected_mid),
            "静止指针滚动后 selected 应跟随指针下新行 {expected_mid}"
        );

        // 继续滚到底：旧行滚出物化带，selected 不得滞留旧行/带外行。
        palette_wheel(cx, pointer, 0.0, -100_000.0);
        let expected_bottom = row_under_pointer(cx).expect("滚到底指针下应有物化行");
        assert_ne!(expected_bottom, expected_mid, "滚到底指针下应换成另一行");
        assert!(
            cx.debug_bounds(palette_row_selector(2)).is_none(),
            "旧选中行 2 应已滚出物化带"
        );
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(expected_bottom),
            "滚到底后 selected 应跟随指针下末段行 {expected_bottom}"
        );

        // 滚动后键盘导航仍正常：↓ 从指针同步行移到下一行。
        cx.simulate_keystrokes("down");
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some((expected_bottom + 1) % 500),
            "滚动后 ↓ 应把选中移到下一行"
        );
        // 滚动后点击仍正常：点静止指针处（指针下新行 expected_bottom，而非键盘选中行）。
        cx.simulate_click(pointer, Default::default());
        palette_pump(cx);
        assert_eq!(
            activated.get(),
            Some(expected_bottom),
            "滚轮同步后点击指针处应激活指针下新行 {expected_bottom}"
        );
        assert!(
            cx.update(|_, cx| app.read(cx).palette.is_none()),
            "激活后面板应关闭"
        );
    }

    /// P2-1 判别式：hover / 滚轮 / 键盘 / 弹簧动画帧均不重建 row_cache/filter；
    /// 仅 query 变化与 set_items 各 +1（等价 recent cache_build_count 测试）。
    #[gpui::test]
    async fn palette_cache_builds_stable_on_hover_scroll_keyboard_and_animation(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        let builds = |cx: &mut VisualTestContext| -> u64 {
            cx.update(|_, cx| palette.read(cx).cache_builds())
        };
        let b0 = builds(cx);

        // hover（触发弹簧帧）不重建。
        let row1 = cx
            .debug_bounds(palette_row_selector(1))
            .expect("行 1 应可见")
            .center();
        cx.simulate_mouse_move(row1, None, Default::default());
        palette_pump(cx);
        assert_eq!(builds(cx), b0, "hover/动画帧不得重建 row_cache/filter");

        // 驱动弹簧动画帧若干次，仍不得重建。
        let mut anim_frames = 0usize;
        for _ in 0..30 {
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            let n = cx.update(|window, cx| window.simulate_next_frame(cx));
            if n == 0 {
                break;
            }
            anim_frames += 1;
            let _ = cx.cx.refresh();
            cx.run_until_parked();
        }
        assert!(anim_frames > 0, "hover 后应有弹簧动画帧被请求");
        assert_eq!(builds(cx), b0, "弹簧动画帧不得重建 row_cache/filter");

        // 滚轮滚动不重建。
        let scroll = cx
            .debug_bounds("command-palette-scroll")
            .expect("滚动容器应渲染")
            .center();
        palette_wheel(cx, scroll, 0.0, -240.0);
        assert_eq!(builds(cx), b0, "滚轮滚动帧不得重建 row_cache/filter");

        // 键盘导航不重建。
        cx.simulate_keystrokes("down down");
        palette_pump(cx);
        assert_eq!(builds(cx), b0, "键盘导航不得重建 row_cache/filter");

        // query 变化恰好重建一次。
        let input = cx.update(|_, cx| palette.read(cx).input_entity());
        cx.update(|window, cx| {
            input.update(cx, |s, cx| s.set_value("mod1", window, cx));
        });
        palette_pump(cx);
        let b1 = builds(cx);
        assert_eq!(b1, b0 + 1, "query 变化应恰好重建一次过滤缓存");

        // set_items 恰好再重建一次。
        let items: Vec<ui::palette::PaletteItem> = (0..3usize)
            .map(|i| {
                ui::palette::PaletteItem::new(
                    format!("fresh-{i}.rs"),
                    "src/fresh.rs",
                    "",
                    |_, _| {},
                )
            })
            .collect();
        cx.update(|_, cx| {
            palette.update(cx, |p, cx| {
                p.set_items(items);
                cx.notify();
            });
        });
        palette_pump(cx);
        assert_eq!(builds(cx), b1 + 1, "set_items 应恰好重建一次行缓存/过滤");
    }

    /// P1-2 resize 判别式：指针停在列表下部某行后缩小窗口高度，可视列表区变短、
    /// 指针落到列表外 → selected 必须清空（不得滞留旧 hover 行）；恢复窗口后移动鼠标
    /// 仍可正常 hover 选中。
    #[gpui::test]
    async fn palette_resize_clears_stale_hover_selection(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let activated = Rc::new(std::cell::Cell::new(None));
        let palette = palette_open_with_500_files(&app, cx, activated.clone());
        let pointer = cx
            .debug_bounds(palette_row_selector(10))
            .expect("行 10 应物化可见")
            .center();
        cx.simulate_mouse_move(pointer, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(10),
            "悬停行 10 应选中行 10"
        );

        // 缩小窗口：列表可视区高度缩到指针 y 之上，指针落到列表外。
        cx.simulate_resize(gpui::size(px(980.), px(400.)));
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            None,
            "resize 后静止指针落到列表可视区外应清 hover 选中"
        );

        // 恢复窗口后鼠标移到另一行仍正常工作。
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        palette_pump(cx);
        let row1 = cx
            .debug_bounds(palette_row_selector(1))
            .expect("恢复窗口后行 1 应可见")
            .center();
        cx.simulate_mouse_move(row1, None, Default::default());
        palette_pump(cx);
        assert_eq!(
            cx.update(|_, cx| palette.read(cx).selected()),
            Some(1),
            "恢复窗口后 hover 行 1 应重新选中行 1"
        );
    }

