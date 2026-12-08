//! `pdf` 自身的测试键位助手（仅 `cfg(test)` 可见）。
//!
//! pdf crate 独立后其测试不能再调根包的 `crate::actions::bind_local_keymaps`
//! （组合函数含 `markdown::wysiwyg::bind_keys` 且定义在根包，会形成依赖反转）。
//! 本助手 = `base::actions::bind_input_keys`（Input 键上下文）+
//! `ui::root::bind_keys`（Root 键上下文），等价于原组合去掉 markdown 部分，
//! 覆盖 pdf 测试真正用到的两套键上下文。

use crate::PdfViewer;
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    Window,
};

/// 安装 pdf 测试所需的本地快捷键（Input + Root 两套键上下文）。
pub fn bind_local_keymaps(cx: &mut App) {
    base::actions::bind_input_keys(cx);
    ui::root::bind_keys(cx);
}

/// 探针窗口的共用容器 widget：整窗渲染 `PdfViewer`（旧内联 `PageProbe`/`FitProbe` 等
/// 单成员 struct 的 `impl Render` 逐字同形，`div().size_full().child(pdf)`）。
///
/// 测试侧新建窗口时把它作为根 view：`let (root, holder, cx) = open_pdf_and_settle(...)`。
pub struct PdfProbeView {
    pub pdf: Entity<PdfViewer>,
}
impl Render for PdfProbeView {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        gpui::div().size_full().child(self.pdf.clone())
    }
}

/// 打开 PDF 并装载到 `is_loaded`（含基础停稳），返回 `(根 view, holder, cx)`。
///
/// - `size` 用各站点原有的 `simulate_resize` 值原样传入（几何不受本 helper 影响）。
/// - 装载判据取各样板的最小公分母：`add_window_view` 建 viewer → `simulate_resize` →
///   轮询 `is_loaded`（≤400 帧即 break）。**更严格的停稳/内容断言一律留在测试内**，
///   本 helper 不替代、不弱化任何既有 settle 判据。
/// - 返回的 `cx` 遮蔽外层 `TestAppContext`（`&mut VisualTestContext`，同旧
///   `add_window_view` 的遮蔽姿势）；后续 `cx.update/simulate_event/executor` 都作用于
///   窗口上下文。
pub fn open_pdf_and_settle<'a>(
    cx: &'a mut TestAppContext,
    pdf_name: &str,
    size: gpui::Size<gpui::Pixels>,
) -> (
    Entity<PdfProbeView>,
    std::rc::Rc<std::cell::RefCell<Option<Entity<PdfViewer>>>>,
    &'a mut gpui::VisualTestContext,
) {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../target/{pdf_name}"));
    assert!(path.exists(), "测试 PDF 应存在: {path:?}");
    cx.update(bind_local_keymaps);
    let holder: std::rc::Rc<std::cell::RefCell<Option<Entity<PdfViewer>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let h = holder.clone();
    let (root, cx) = cx.add_window_view(move |_window, cx| {
        let pdf = cx.new(|cx| PdfViewer::new(path.clone(), cx));
        *h.borrow_mut() = Some(pdf.clone());
        PdfProbeView { pdf }
    });
    cx.simulate_resize(size);
    let mut loaded = false;
    for _ in 0..400 {
        cx.run_until_parked();
        loaded = cx
            .update(|_w, cx| {
                holder
                    .borrow()
                    .as_ref()
                    .map(|pv| pv.read(cx).is_loaded())
                    .unwrap_or(false)
            });
        if loaded {
            break;
        }
    }
    assert!(loaded, "测试 PDF 应加载完成: {pdf_name}");
    (root, holder, cx)
}

/// holder（`Rc<RefCell<Option<Entity<PdfViewer>>>>`）的只读速通：
/// `holder.borrowv().read(cx)` 等价于 holder `borrow()` 后接 `as_ref().unwrap()`
/// 解包的旧写法（借用随语句结束释放）。
///
/// 返回持有 `Ref` 借用的守卫而非裸 `&Entity`（借用在函数内 drop 即悬垂，
/// 必须是带声明周期借用的守卫），语义与旧写法逐字节等价。
pub(crate) trait HolderV {
    fn borrowv(&self) -> PdfHolderRef<'_>;
}

/// `Entity<PdfViewer>` 的只读借用守卫：持有一个 `Ref`，`*g` 解到实体。
pub(crate) struct PdfHolderRef<'a>(std::cell::Ref<'a, Option<Entity<PdfViewer>>>);

impl std::ops::Deref for PdfHolderRef<'_> {
    type Target = Entity<PdfViewer>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().unwrap()
    }
}

impl HolderV for std::rc::Rc<std::cell::RefCell<Option<Entity<PdfViewer>>>> {
    fn borrowv(&self) -> PdfHolderRef<'_> {
        PdfHolderRef(self.borrow())
    }
}
