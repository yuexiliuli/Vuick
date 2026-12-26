//! `EditorApp` 构造与窗口注册：实体创建/注册、初始主题与字号偏好落地、
//! 焦点句柄，以及命令行首参打开与自动化测试钩子（非渲染/预览职责）。

use super::*;

impl EditorApp {
    /// 创建并注册 `EditorApp` 实体（作为窗口的第一层视图，外层再由
    /// `ui::root::Root` 宿主包裹）。
    /// shell 独立 crate 后由二进制壳 `main.rs` 消费，`pub(crate)` → `pub`。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> EditorApp {
        Self::new_impl(window, cx, None, WindowRole::Primary, true)
    }

    /// 「拖出拆分」创建独立文件窗口：首个选项卡直接采用拖出的选项卡快照。
    /// 返回的 `EditorApp` 角色为 `Detached`，它的选项卡再被拖出 = 还原回主窗口。
    pub(crate) fn new_detached(
        window: &mut Window,
        cx: &mut Context<Self>,
        first_tab: DetachedTab,
    ) -> EditorApp {
        Self::new_impl(window, cx, Some(first_tab), WindowRole::Detached, false)
    }

    /// 「媒体在新窗口打开」创建的独立媒体窗口：角色 `Media`（普通拖拽语义，非 Detached），
    /// 但**不承担**启动/退出/会话职责（不读 CLI 首参、不恢复会话、不挂退出/托盘钩子）——这些
    /// 职责只属于首个主窗口。媒体由调用方在窗口创建后经 `open_file_here` 补开（media_window.rs）。
    /// `#[doc(hidden)] pub`：`tests/media.rs` 新媒体窗口尺寸记录断言（§8.6 外提清单）。
    #[doc(hidden)]
    pub fn new_media_window(window: &mut Window, cx: &mut Context<Self>) -> EditorApp {
        Self::new_impl(window, cx, None, WindowRole::Media, false)
    }

    pub(super) fn new_impl(
        window: &mut Window,
        cx: &mut Context<Self>,
        first_tab: Option<DetachedTab>,
        role: WindowRole,
        startup: bool,
    ) -> EditorApp {
        let focus_handle = cx.focus_handle();
        // 宿主实体自身的弱句柄与 id（AppHost `&self` 服务经它再入宿主实体）。
        let own_weak = cx.weak_entity();
        let own_entity_id = cx.entity_id();
        // 侧边栏搜索输入框：内容变化 → 重刷 app（从而重算并展示搜索结果）。
        // **输入实体为域自有态**（`shell_sidebar::Sidebar::search_input`），此处创建后
        // 传入实体构造；宿主只经 `search_state(cx)` 兼容读取器取句柄做订阅/粘贴。
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索文件与内容…")
                .default_value("")
        });
        // 侧边栏搜索输入框：内容变化 → 更新「防抖待提交查询」并即时刷新输入框渲染；
        // 防抖期满才提交给扫描（连续输入不再每键全量重扫大文档正文）。订阅仍挂宿主
        // （`this.search_state(cx)` 取实体句柄），转发到域实体 `schedule_search_debounce`。
        let search_sub = cx.subscribe(&search, |this, _emitter, _ev: &InputEvent, cx| {
            let value = this.search_state(cx).read(cx).value().to_string();
            this.schedule_search_debounce(value, cx);
        });
        // 加载持久化用户偏好（主题三态 / 字号 / 侧边栏宽度；缺失或损坏 → 默认）。
        let prefs = UserPrefs::load();
        // 「减少动效」偏好（config.json `reduce_motion`）→ gpui App 级旗标。所有消费者
        // （with_spring / PDF 切换覆盖层 / 动图时钟 / 滚动条 / 滑条）统一读
        // `cx.reduce_motion()`，声明一次全站一致生效；None（未设置）= 动画照常。
        cx.set_reduce_motion(prefs.reduce_motion.unwrap_or(false));
        // 打开文件夹根路径（启动恢复文件树；`prefs` 随后被逐字段消费，先取出）。
        let opened_folder = prefs.opened_folder.clone();
        // 最近打开（文件夹 / 文件）：新→旧的路径列表，跨重启恢复「打开最近」面板。
        let recent_folders = prefs.recent_folders.clone();
        let recent_files = prefs.recent_files.clone();
        // 初始主题：按偏好解析（Follow → 当前系统明暗；Light/Dark → 强制）。
        let start_dark = prefs.theme.resolved_dark(cx.window_appearance());
        let start_font = prefs
            .font_size
            .map(|v| v.clamp(FONT_MIN, FONT_MAX))
            .unwrap_or(DEFAULT_FONT_SIZE);
        // 模型半状态统一容器在 shell_core::AppModel——启动初值在此**一次性汇集**
        // 交给 `AppModel::new`（语义与 `new_impl` 的同名字段一致；零选项卡 +
        // active_tab=0 起手，其余派生状态取模型内默认）。
        let model = Rc::new(RefCell::new(AppModel::new(
            // 顶部状态文字（状态栏）：默认「就绪 / 正常」。
            SharedString::from("就绪"),
            true,
            // 编辑器正文字号（按偏好 clamp 到允许区间）。
            start_font,
            // 初始主题：按偏好解析（Follow → 当前系统明暗；Light/Dark → 强制）。
            start_dark,
            // 手动切主题会退到强制档；此处仅为「跟随 / 强制」的偏好记录。
            prefs.theme,
            // 全站主题（人格预设 / 自定义覆盖 / 音乐皮肤）：随偏好恢复，refresh_theme_ui 消费。
            prefs.theme_preset.clone(),
            prefs.theme_custom.clone(),
            prefs.music_skin.clone(),
            // PDF 画布背景偏好：启动即随配置恢复（默认跟随主题；显式档在打开时冻结）。
            prefs.pdf_bg,
            prefs.pdf_bg_custom.clone(),
            // 会话恢复 / 托盘 / 媒体打开位置开关：None（未设置）= 默认开/关。
            prefs.session_restore.unwrap_or(true),
            prefs.close_to_tray.unwrap_or(false),
            prefs.media_new_window.unwrap_or(true),
            prefs.reuse_media_window.unwrap_or(true),
            // 「记住阅读进度」开关：None = 默认开。
            prefs.restore_reading_progress.unwrap_or(true),
            // 「减少动效」开关：None = 默认关（动画照常）；与上面 `set_reduce_motion` 同值。
            prefs.reduce_motion.unwrap_or(false),
            // 「阅读面钉标题」开关：None = 默认关（对齐 config::markdown::STICKY_SCROLL）。
            prefs
                .md_sticky_scroll
                .unwrap_or(config::markdown::STICKY_SCROLL),
            // 「概览标尺」开关：None = 默认开（对齐 config::layout::OVERVIEW_RULER）。
            prefs
                .overview_ruler
                .unwrap_or(config::layout::OVERVIEW_RULER),
            // 「编辑区代码标题吸顶」开关：None = 默认开（对齐 config::layout::STICKY_SCROLL）。
            prefs
                .editor_sticky_scroll
                .unwrap_or(config::layout::STICKY_SCROLL),
            // 媒体窗口记录尺寸：None（未记录）= 新开跟随发起窗口大小。
            prefs.music_window_size.map(|(w, h)| gpui::size(px(w), px(h))),
            prefs.video_window_size.map(|(w, h)| gpui::size(px(w), px(h))),
            // 主窗口记录尺寸：None（未记录）= 启动恢复用默认 980×720。
            prefs
                .main_window_size
                .map(|(w, h)| gpui::size(px(w), px(h))),
            // 最近打开（文件夹 / 文件）：新→旧的路径列表，跨重启恢复「打开最近」面板。
            recent_folders,
            recent_files,
            // A4：PDF 书签进程级读盘一次（`load_cached`；每窗构造都读盘是浪费）。
            shell_pdf::bookmarks::load_cached(),
            // 阅读进度进程级读盘一次（路径守卫缓存；`VUICK_TEST` 下 .tmp 隔离目录）。
            session_store::reading_progress::load_cached(&AppModel::reading_progress_path()),
        )));
        // 侧边栏渲染/事件实体（shell_sidebar 域 crate）：经共享 model + 宿主弱引用
        // + 搜索输入实体（域自有态）构造；宿主渲染期以 `&mut self.sidebar` 入参调用其
        // 外壳/目录/搜索/文件树渲染。
        let sidebar_view = cx.new(|_| {
            shell_sidebar::Sidebar::new(model.clone(), own_weak.clone(), search.clone())
        });
        // 选项卡栏渲染/事件实体（shell_tabs 域 crate）：共享 model + 宿主弱引用构造；
        // 宿主渲染期以 `&mut self.tab_bounds`（拖拽命中槽）/ `&self.tab_bar_hscroll` 入参
        // 调用其 render_tab_bar，事件回调经 TabsHost 反调宿主。
        let tab_bar_view = cx.new(|_| shell_tabs::TabBar::new(model.clone(), own_weak.clone()));
        let mut app = EditorApp {
            model,
            sidebar_view,
            tab_bar_view,
            menu_bar_selection: ui::menu::MenubarSelection::new(),
            tab_bar_hscroll: TableScrollState::new(),
            tab_hscroll_delay: SeqAfter::default(),
            notifications: Vec::new(),
            notification_autohide_seq: 0,
            notification_timers: Vec::new(),
            // 分割条面板状态（PanesState 在 shell_core）：split_ratio=0.5 / split_drag / 
            // pending_split_ratio / splitter_hovered 四态收敛为一字段，默认值同旧逐字段。
            panes: PanesState::default(),
            sidebar: sidebar::SidebarChromeState {
                open: true,
                // 视频自动隐藏的手动打开覆盖默认关闭（视频激活即藏）。
                video_hide_override: false,
                view: sidebar::SidebarView::Toc,
                // 目录面板默认收起（仅留 46px 活动栏，不挤占正文）；
                // 点活动栏「目录」按钮再展开。
                panel_open: false,
                toc_collapsed: Default::default(),
                toc_tab: None,
                toc_vscroll: gpui::ScrollHandle::new(),
                search_vscroll: gpui::ScrollHandle::new(),
                files: sidebar::FileTreeState::default(),
                files_layout: None,
                files_vscroll: gpui::ScrollHandle::new(),
                toc_width: None,
                toc_cache: None,
                // 有持久化宽度 → 恢复并固定为手动宽度；否则保持随内容自适应。
                width: prefs.sidebar_width.unwrap_or(SIDEBAR_WIDTH),
                width_auto: prefs.sidebar_width.is_none(),
                resize: None,
                resize_hovered: false,
            },
            _search_sub: search_sub,
            open_fast_count: 0,
            open_finish_count: 0,
            open_dialog_calls: 0,
            last_title_ctrl_fg: None,
            title_ctrl_fg_probe: std::rc::Rc::new(std::cell::RefCell::new(
                TitleCtrlIconFg::default(),
            )),
            linux_title_ctrl_probe: std::rc::Rc::new(std::cell::RefCell::new(None)),
            linux_title_drag_probe: std::rc::Rc::new(std::cell::RefCell::new(None)),
            material_layer_cache: None,
            tab_bounds: Vec::new(),
            drag_ghost: None,
            constructing: false,
            drag_ghost_pending: false,
            window_close_pending: false,
            window_close_force_quit: false,
            quit_requests: 0,
            close_session_save_count: 0,
            role,
            media_lock_menu: Default::default(),
            pdf_menu: Default::default(),
            tab_bar_menu: Default::default(),
            file_tree_menu_entity: None,
            file_tree_prompt: None,
            // 文件树「过滤文件名」输入框（A4 惰性）：启动不建（文件面板默认收起、首帧不
            // 渲染该输入框），首次打开「文件」面板经 `ensure_files_filter` 创建（sidebar 模块）。
            files_filter_state: None,
            _files_filter_sub: None,
            recent_panel: None,
            _recent_panel_sub: None,
            focus_handle,
            md_scroll_sync: MdScrollSync::default(),
            rp_last: None,
            _appearance_sub: None,
            // 专用媒体窗口尺寸变化订阅：仅 `new_media_window`（`role == Media`）构造并在
            // 下方注册（未注册 = None）。
            _bounds_sub: None,
            // 主窗口尺寸变化订阅：仅 `startup` 构造并在下方注册（未注册 = None，见
            // `if startup` 分支）。
            _main_bounds_sub: None,
            palette: None,
            _palette_sub: None,
            about_panel: None,
            _about_sub: None,
            // 音乐播放器视图（惰性创建；退出音乐模式不销毁 MusicView——播放继续）。
            music: None,
            _music_sub: None,
            // 状态栏 PDF 页码输入框（A3）：懒建（首个 PDF 阅读帧 render 期）+ 订阅，
            // 此处 None 起手。
            pdf_page_input: None,
            _pdf_page_input_focused: false,
            _pdf_page_input_sub: None,
            own_weak,
            own_entity_id,
        };
        app.register_window(window, cx);
        // 打开文件夹持久化 → 启动恢复：**仅当「恢复上次会话」开启时生效**（与恢复上次
        // 选项卡同一开关——关闭恢复 = 干净启动，不再自动重开上次打开的文件夹）。
        // opened_folder 仍持久化，手动打开文件夹 / 导入设置不受此门控影响。
        // 路径失效 / 不存在 → 不设根，首次 `persist_prefs` 时清掉（写 null）。
        let restore_folder = opened_folder.filter(|_| app.model.borrow().session_restore);
        if let Some(folder) = restore_folder {
            let p = PathBuf::from(&folder);
            if p.is_dir() {
                app.sidebar.files.set_root(Some(p.clone()));
                app.sidebar.files.expanded.insert(p.clone());
                app.spawn_file_tree_scan(p, window, cx);
                app.sidebar.view = sidebar::SidebarView::Files;
                app.sidebar.open = true;
                app.sidebar.panel_open = true;
            } else {
                // 根失效：files.root 保持 None，persist_prefs 把 opened_folder 写回 null。
                app.persist_prefs();
            }
        }
        // 把解析出的初始主题落地到全局 ui::theme（覆盖 main.rs 写死的基准主题，
        // 首帧前完成，避免「先亮后暗」闪一下）。
        // 守卫 =「有效主题」是否相对当前全局有变化：明暗档 / 人格预设 / 自定义覆盖任一维。
        // Theme::apply 内部会 `refresh_windows`（入队 RefreshWindows 效果），构造期入队的
        // 该效果会在 `open_window` 同步首帧**之后**才 flush → 新窗口白画一整帧冗余重绘
        //（大档拆窗松手延时的大头之一）。跳过不丢视觉（同主题同色板）。
        // P1-3：「默认亮档 + 自定义重点色」重启时暗档相同但 custom 非空 → 仍须 apply
        //（旧守卫只看 is_dark 会跳过，preset/custom 不生效）。
        let theme_changed = {
            let model = app.model.borrow();
            let preset_is_default = ui::theme::PRESETS
                .iter()
                .find(|p| p.id == model.theme_preset)
                .map(|p| p.id == "default")
                .unwrap_or(true);
            ui::theme::Theme::global(cx).is_dark() != model.dark_mode
                || !preset_is_default
                || !model.theme_custom.is_empty()
        };
        if theme_changed {
            app.refresh_theme_ui(cx);
        }
        // 运行中跟随系统深浅色：事件订阅（Windows 经 WM_SETTINGCHANGE 驱动）。
        // 仅在「跟随」模式生效；强制档下外观变化被忽略，切回跟随由
        // `follow_system_theme` 立即按当前系统落地。
        let weak = cx.weak_entity();
        app._appearance_sub = Some(window.observe_window_appearance(
            move |_window: &mut Window, cx: &mut App| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |this, cx| {
                        let dark = matches!(
                            cx.window_appearance(),
                            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
                        );
                        // 先提纯 Boolean 再进 if（条件里的 borrow 临时 Ref 存活整个
                        // 分支 → 块内 borrow_mut 运行期双借 panic）。
                        let follow = this.model.borrow().theme_pref == ThemePref::Follow;
                        let not_equals_dark = this.model.borrow().dark_mode != dark;
                        if follow && not_equals_dark {
                            this.model.borrow_mut().dark_mode = dark;
                            this.refresh_theme_ui(cx);
                        }
                    });
                }
            },
        ));
        // 专用媒体窗口（`new_media_window` 创建 = `role == Media`）尺寸变化订阅：
        // 用户 resize 后按当前角色自动记录音乐/视频窗口尺寸到 config.json（下次新开按记录
        // 尺寸）。主窗口 / 拖出 / 复用目标不注册（不记录，尺寸各自沿用自身，见 media_window.rs）。
        // 最大化/全屏不记录（尺寸随系统态跳变无意义）；重复 resize 去重在 `record_media_window_size`。
        if role == WindowRole::Media {
            app._bounds_sub = Some(cx.observe_window_bounds(window, |this, window, cx| {
                if window.is_maximized() || window.is_fullscreen() {
                    return;
                }
                this.record_media_window_size(window.bounds().size, cx);
            }));
        }
        // 主窗口（`startup` 创建）尺寸变化订阅：用户 resize 后记录窗口化尺寸到
        // config.json（下次启动按记录尺寸居中打开，见 `src/main.rs` 启动恢复）。
        // 专精媒体窗口 / 拖出窗口不注册（不记录，各自尺寸语义见 media_window.rs）。
        // 最大化/全屏不记录（尺寸随系统态跳变无意义）；重复 resize 去重在
        // `record_main_window_size`；首帧若回调一次初始尺寸 → 去重（与记录相同不写）无害。
        if startup {
            app._main_bounds_sub = Some(cx.observe_window_bounds(window, |this, window, cx| {
                if window.is_maximized() || window.is_fullscreen() {
                    return;
                }
                this.record_main_window_size(window.bounds().size, cx);
            }));
        }
        if let Some(first_tab) = first_tab {
            // 拆出/拖拽产生的独立窗口：首个选项卡直接收纳（不额外建空选项卡）。
            // 构造期抑制 adopt/activate 的 `cx.notify()`（存入 effect 队列）——它们会在
            // `open_window` 同步首帧之后才 flush，白画一整帧冗余；构造后紧接同步首帧，
            // 无需这些预渲染 notifies（见字段 `constructing` 注释）。
            app.constructing = true;
            app.adopt_tab(first_tab, Some(window), cx);
            app.constructing = false;
        }
        // 不再给普通窗口预建初始空选项卡：新模型下启动即「零选项卡 → 欢迎页」，
        // 只有用户点了「新建文件」、双击欢迎页或打开文件（内部 `open_file` → `make_tab`）
        // 才出现第一个选项卡（见 `render_body`：`tabs.is_empty()` 整屏欢迎页）。

        // 命令行参数：第一个参数作为初始打开文件（`open_file` 新建一个选项卡载入；
        // 之前的「复用首个空选项卡」随零 tab 启动模型一并移除——效果等价，都是只留
        // 打开的那个文件选项卡）。**显式打开文件时跳过会话恢复**（显式意图优先）。
        // 仅首个主窗口（`startup=true`）执行；`new_detached` / `new_media_window` 不读
        // CLI 首参、不恢复会话——否则媒体重定向到新窗口后，新窗口会再次读同一 CLI 参数
        // 造成重定向循环，且会重复恢复全量会话（media_window 侧设计决策，见该模块）。
        if startup {
            let mut args = std::env::args_os();
            args.next(); // 跳过程序名
            let mut opened_cli_file = false;
            if let Some(first) = args.next() {
                let p = PathBuf::from(&first);
                if p.is_file() {
                    app.open_file(&p.to_string_lossy(), window, cx);
                    opened_cli_file = true;
                }
            }
            // 无显式打开文件才尝试恢复上次会话（开关开启 + 清单存在且有效才恢复；
            // 测试构建不触碰真实会话目录，见 session 模块）。
            if !opened_cli_file {
                #[cfg(not(test))]
                {
                    app.restore_session(window, cx);
                }
            }
            // 原「WY_AUTOTEST：CLI 打开后立即开启 WYSIWYG」自动化测试钩子已随
            // 「md 打开默认进入 WYSIWYG」移除（2026-11-18）：小文档在 `open_file_here`
            // 同步进入、大文档在 `spawn_progressive_open` 起点建 pending live2 空壳
            // （首帧即全宽 WYSIWYG），全文就绪后最终安装，无需 env 门控；留着会在已进入
            // 的 tab 上再走 `toggle_live_test` 的 OFF 分支（live2.is_some() → commit_live）
            // 反而退出——语义反向，故整段删除。
        }
        // 启动首帧墙钟（VUICK_STARTUP_DIAG=1 门控，默认零开销零行为）：
        // A1 后本段 ≈ `EditorApp::new` 结束段——`restore_session` 只完成「读清单 +
        // 登记首帧后渐进恢复」，**首帧前不做任何逐选项卡打开**（恢复在首帧 render
        // 之后按帧逐个进行，见 session.rs `schedule_restore`／`restore_step`）。
        if startup {
            base::startup::mark("restore");
        }
        // 主窗口职责（尺寸记录 + 托盘 HWND/图标 + should_close 钩子）：仅 `startup`
        // 构造的主窗口安装；独立窗口自转正时由 [`Self::promote_to_primary`] 复用同一
        // helper 安装（不重复读 CLI / 不恢复会话 / 不重设托盘开关）。
        // 全局退出/窗口关闭钩子由注册表在首次注册窗口时一次性安装（`ensure_registry_hooks`）。
        if startup {
            app.install_primary_duties(window, cx, true);
        }
        app
    }

    /// 安装「主窗口职责」（首个主窗口 `startup` 与 `Detached` 自转正共用）：
    /// - 主窗口尺寸变化订阅（`_main_bounds_sub.is_none()` 时；转正窗口此前未注册）；
    /// - Windows：记录主窗口原生 HWND、按首帧/下一帧重挂托盘图标与窗口图标；
    /// - `on_window_should_close` 弱句柄闭包 → [`Self::close_needs_no_confirm`]。
    ///
    /// `sync_tray_pref`：仅 **startup 首个主窗口**从自身 model 落地 `tray::set_close_to_tray`
    /// （启动恢复偏好）。转正窗口**不得**用旧独立窗口的 model 值覆盖全局较新开关（reviewer
    /// P2）——转正由调用方从全局开关回写自身 model。
    pub(super) fn install_primary_duties(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        sync_tray_pref: bool,
    ) {
        if self._main_bounds_sub.is_none() {
            self._main_bounds_sub = Some(cx.observe_window_bounds(window, |this, window, cx| {
                if window.is_maximized() || window.is_fullscreen() {
                    return;
                }
                this.record_main_window_size(window.bounds().size, cx);
            }));
        }
        // 关闭到托盘接线（Windows）：提取主窗口原生 HWND 交给 tray crate；托盘图标/
        // 窗口图标 defer 到首帧后（A5：不挡首帧）；`on_window_should_close` 跨平台注册，
        // 钩子体统一走 `close_needs_no_confirm`（托盘分支在方法内 `#[cfg(windows)]`）。
        // 不从 `cfg(not(test))` 排除：tray 测试构建为纯 flag/no-op，headless 经
        // `simulate_close` 可断言钩子行为。
        #[cfg(windows)]
        {
            use raw_window_handle::HasWindowHandle as _;
            if let Ok(handle) = window.window_handle()
                && let raw_window_handle::RawWindowHandle::Win32(win32) = From::from(handle)
            {
                tray::set_main_hwnd(win32.hwnd.get());
            }
            if sync_tray_pref {
                tray::set_close_to_tray(self.model.borrow().close_to_tray);
            }
            window.on_next_frame(move |_window, _cx| {
                tray::ensure_tray_icon();
                tray::set_window_icon();
            });
        }
        let app_weak = self.own_weak.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(app) = app_weak.upgrade() else {
                if !Self::has_any_live_primary_or_detached(cx) {
                    tray::shutdown();
                }
                return true;
            };
            app.update(cx, |this, cx| this.close_needs_no_confirm(window, cx))
        });
    }

    /// 将本窗口（仅 `Detached`）转正为主窗口：同步角色/注册表、安装主窗口职责、
    /// 清会话指纹并立即落盘（新主窗口接管单份会话清单），向观察者通知。幂等：已是
    /// `Primary` 直接返回；`Media` 不允许转正（debug 断言）。
    pub(super) fn promote_to_primary(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        debug_assert!(
            matches!(self.role, WindowRole::Primary | WindowRole::Detached),
            "Media window must not be promoted to Primary"
        );
        if self.role == WindowRole::Primary {
            return;
        }
        if self.role != WindowRole::Detached {
            return;
        }
        self.role = WindowRole::Primary;
        if cx.has_global::<EditorAppRegistry>() {
            cx.global_mut::<EditorAppRegistry>()
                .windows
                .set_role_by_entity(self.own_entity_id, WindowRole::Primary);
        }
        // 全局托盘开关是较新真值（独立窗口构造时的 model 副本可能陈旧）：转正只回写
        // 自身 model，不反向覆盖全局。
        self.model.borrow_mut().close_to_tray = tray::close_to_tray_enabled();
        self.install_primary_duties(window, cx, false);
        // 新主窗口接管会话：清旧指纹（候选窗口此前从不落盘）→ 立即持久化其选项卡。
        {
            let mut model = self.model.borrow_mut();
            model.session_slot_hashes.clear();
            model.session_last_manifest_digest = None;
        }
        self.schedule_session_flush(cx, true);
        cx.notify();
    }

    /// 是否存在「除本窗口外其它存活的 Primary/Detached 窗口」（Media 不计：无
    /// Primary/Detached 时托盘入口随主窗口撤除，Media 窗口继续存活）。
    fn has_other_live_primary_or_detached(&self, cx: &App) -> bool {
        Self::has_other_live_primary_or_detached_excluding(cx, self.own_entity_id)
    }

    fn has_other_live_primary_or_detached_excluding(cx: &App, exclude: EntityId) -> bool {
        let Some(registry) = cx.try_global::<EditorAppRegistry>() else {
            return false;
        };
        let live_ids: Vec<gpui::WindowId> = cx.windows().into_iter().map(|h| h.window_id()).collect();
        registry.windows.iter().any(|entry| {
            entry.weak.entity_id() != exclude
                && matches!(entry.role, WindowRole::Primary | WindowRole::Detached)
                && entry.weak.upgrade().is_some()
                && live_ids.contains(&entry.handle.window_id())
        })
    }

    fn has_any_live_primary_or_detached(cx: &App) -> bool {
        let Some(registry) = cx.try_global::<EditorAppRegistry>() else {
            return false;
        };
        let live_ids: Vec<gpui::WindowId> = cx.windows().into_iter().map(|h| h.window_id()).collect();
        registry.windows.iter().any(|entry| {
            matches!(entry.role, WindowRole::Primary | WindowRole::Detached)
                && entry.weak.upgrade().is_some()
                && live_ids.contains(&entry.handle.window_id())
        })
    }

    /// 共享关窗确认入口（`on_window_should_close` 钩子 / Linux 自绘 Close 钮共用）：
    /// 返回 `true` = 无需确认、调用方应真正关闭本窗口（native 放行 / 自绘 `remove_window`）；
    /// `false` = 已拦截（托盘隐藏 / force_quit 整应用退出 / 确认流在途或已 spawn）。
    ///
    /// 顺序：
    /// 1) 先取托盘强制退出标记（`take_force_quit`，一次性消费，先于 `should_close_to_tray`）：
    ///    force_quit → 整应用退出语义（clean：保存会话 + `tray::shutdown` + `cx.quit` 并
    ///    返回 false；dirty：走确认流但确认尾同样 `cx.quit`，不转正/不 remove 留 app）。
    /// 2) 普通关窗：Windows 托盘开关命中 → 隐藏主窗口返回 false（不删窗不转正）。
    /// 3) 有需确认 tab → 置位重入守卫 + spawn 逐 tab 确认流（普通模式：确认尾仅移除本窗口，
    ///    由 `on_window_closed` → reconcile 决定转正）。
    /// 4) clean：主窗口先保存最终会话；排除 self 后无其它存活 Primary/Detached（含仅 Media
    ///    或最后窗口）→ `tray::shutdown()` 撤除悬空的托盘入口；返回 true 放行。
    pub(super) fn close_needs_no_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let force_quit = tray::take_force_quit();
        if force_quit {
            if self.has_tabs_needing_confirm() {
                if self.window_close_pending {
                    // 确认流已在途（普通关窗触发）：补置 force 模式，确认流尾才会整应用
                    // 退出而非普通关窗；不可只消费 FORCE_QUIT 后静默返回。
                    self.window_close_force_quit = true;
                    return false;
                }
                self.window_close_pending = true;
                self.window_close_force_quit = true;
                self.spawn_window_close_confirmation(window, cx);
                return false;
            }
            if self.is_primary() {
                self.save_session_before_close(cx);
            }
            tray::shutdown();
            self.request_app_quit(cx);
            return false;
        }
        #[cfg(windows)]
        if tray::should_close_to_tray() {
            tray::hide_main_window();
            return false;
        }
        if self.has_tabs_needing_confirm() {
            if self.window_close_pending {
                return false;
            }
            self.window_close_pending = true;
            self.window_close_force_quit = false;
            self.spawn_window_close_confirmation(window, cx);
            return false;
        }
        if self.is_primary() {
            self.save_session_before_close(cx);
        }
        if !self.has_other_live_primary_or_detached(cx) {
            tray::shutdown();
        }
        true
    }

    /// spawn 逐 tab 关窗确认流（`window_close_pending` 重入守卫由调用方置位）。
    fn spawn_window_close_confirmation(&self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity();
        window
            .spawn(cx, async move |cx| {
                EditorApp::run_window_close_confirmation(cx, &this).await;
            })
            .detach();
    }

    /// 把本窗口登记进全局 `EditorAppRegistry`（惰性清理已关闭窗口的失效项）。
    pub(super) fn register_window(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<EditorAppRegistry>() {
            cx.set_global(EditorAppRegistry::default());
        }
        Self::ensure_registry_hooks(cx);
        let weak = cx.weak_entity();
        let handle = window.window_handle();
        let role = self.role;
        let registry = cx.global_mut::<EditorAppRegistry>();
        registry.windows.retain_weak();
        registry.windows.register(weak, handle, role);
    }

    /// 每 App 一次性安装窗口关闭/应用退出全局钩子（detach 订阅随 App 存活；不随窗口
    /// 销毁）。`App::on_app_quit` 显式限定：Context 固有同名方法会遮蔽 App 方法。
    fn ensure_registry_hooks(cx: &mut Context<Self>) {
        if !cx.has_global::<EditorAppRegistry>() {
            cx.set_global(EditorAppRegistry::default());
        }
        if cx.global::<EditorAppRegistry>().hooks_installed {
            return;
        }
        {
            let registry = cx.global_mut::<EditorAppRegistry>();
            registry.hooks_installed = true;
            registry.hooks_install_count = registry.hooks_install_count.wrapping_add(1);
        }
        let app: &App = &*cx;
        App::on_window_closed(app, |app, window_id| {
            EditorApp::handle_window_closed(app, window_id);
        })
        .detach();
        App::on_app_quit(app, |app| {
            EditorApp::handle_app_quit(app);
            async {}
        })
        .detach();
    }

    /// `App::on_window_closed`：仅处理注册表中的 EditorApp 窗口；未知 WindowId（拖拽
    /// ghost 窗 / 测试占位窗）直接早退，不 defer、不误判托盘。删除条目后 `defer`
    /// reconcile（窗口关闭回调在更新栈 trail 内，不能跨窗 update）。
    fn handle_window_closed(app: &mut App, window_id: gpui::WindowId) {
        if !app.has_global::<EditorAppRegistry>() {
            return;
        }
        let removed = app
            .global_mut::<EditorAppRegistry>()
            .windows
            .remove_window(window_id);
        if removed.is_none() {
            return;
        }
        app.defer(|cx| EditorApp::reconcile_after_close(cx, true));
    }

    /// 应用退出兜底（`App::on_app_quit`，每 App 一次）：快照当前存活 Primary → 保存
    /// 会话 → `tray::shutdown()`。测试构建 / `VUICK_TEST` 下不触盘（`is_test_build`）。
    fn handle_app_quit(app: &mut App) {
        #[cfg(not(test))]
        if !base::diag::is_test_build() {
            let primary = app.try_global::<EditorAppRegistry>().and_then(|registry| {
                registry
                    .windows
                    .iter()
                    .find(|entry| {
                        entry.role == WindowRole::Primary && entry.weak.upgrade().is_some()
                    })
                    .and_then(|entry| entry.weak.upgrade())
            });
            if let Some(entity) = primary {
                entity.update(app, |this, cx| this.save_session(cx));
            }
            tray::shutdown();
        }
        #[cfg(test)]
        let _ = app;
    }

    /// 窗口关闭后的角色协调（defer 到 effect flush，所有窗口已出更新栈）：
    /// 存在存活 Primary 则不动；否则倒序选最新存活 `Detached`（绝不含 Media）转正。
    /// `AnyWindowHandle::update` Err 不直接删 entry：仅窗口 id 已不在 `App::windows()`
    /// 才删；仍在（on-stack 候选）则 `defer` 重试一次（防丢转正）。最后无任何存活
    /// Primary/Detached（含仅 Media / 最后窗口）→ `tray::shutdown()`（幂等）。
    fn reconcile_after_close(app: &mut App, allow_retry: bool) {
        if !app.has_global::<EditorAppRegistry>() {
            return;
        }
        {
            let registry = app.global_mut::<EditorAppRegistry>();
            registry.reconcile_calls = registry.reconcile_calls.wrapping_add(1);
        }
        let snapshot = app.global::<EditorAppRegistry>().windows.snapshot();
        let live_ids: std::collections::HashSet<gpui::WindowId> =
            app.windows().into_iter().map(|h| h.window_id()).collect();
        let is_live = |entry: &WindowEntry| {
            entry.weak.upgrade().is_some() && live_ids.contains(&entry.handle.window_id())
        };
        let has_live_primary = snapshot
            .iter()
            .any(|entry| entry.role == WindowRole::Primary && is_live(entry));
        if !has_live_primary {
            let candidate = snapshot
                .iter()
                .rev()
                .find(|entry| entry.role == WindowRole::Detached && is_live(entry))
                .cloned();
            if let Some(candidate) = candidate {
                let window_id = candidate.handle.window_id();
                let weak = candidate.weak.clone();
                let updated = candidate.handle.update(app, |_root, window, cx| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(cx, |this, cx| this.promote_to_primary(window, cx));
                    }
                });
                if updated.is_err() {
                    let still_open = app.windows().iter().any(|h| h.window_id() == window_id);
                    if !still_open {
                        let _ = app
                            .global_mut::<EditorAppRegistry>()
                            .windows
                            .remove_window(window_id);
                    } else if allow_retry {
                        app.defer(|cx| EditorApp::reconcile_after_close(cx, false));
                    }
                }
            }
        }
        // 重新快照（promote 会改 role）：无任何存活 Primary/Detached → 撤托盘入口。
        let snapshot = app.global::<EditorAppRegistry>().windows.snapshot();
        let live_ids: std::collections::HashSet<gpui::WindowId> =
            app.windows().into_iter().map(|h| h.window_id()).collect();
        let has_live_owner = snapshot.iter().any(|entry| {
            matches!(entry.role, WindowRole::Primary | WindowRole::Detached)
                && entry.weak.upgrade().is_some()
                && live_ids.contains(&entry.handle.window_id())
        });
        if !has_live_owner {
            tray::shutdown();
        }
    }

    /// 选项卡的编辑焦点句柄：逻辑在 `AppModel::tab_focus_handle`
    /// （shell_core::actions，模型直读）；此处 glue 转发。
    pub(super) fn tab_focus_handle(&self, idx: usize, cx: &App) -> FocusHandle {
        let host: &dyn AppHost = self;
        self.model.borrow().tab_focus_handle(idx, host, cx)
    }

    /// 当前激活选项卡的编辑区焦点句柄（供入口聚焦，二进制壳 `main.rs` 消费）。
    pub fn editor_focus_handle(&self, cx: &App) -> FocusHandle {
        let active_idx = self.model.borrow().active_tab;
        self.tab_focus_handle(active_idx, cx)
    }
}
