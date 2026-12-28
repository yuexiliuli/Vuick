//! 自绘通知：`Notification` 构建器 + 卡片渲染，替代
//! `gpui_component::notification::{Notification, NotificationType}`。
//!
//! # 存储与生命周期
//! 通知**容器与计时由调用方（App）自持**：`EditorApp::notifications` 保存 `Notification` 数据，
//! 渲染时经 [`Notification::render_card`] 产出卡片；点击关闭 / 定时移除走 App 自己的
//! `remove_notification1::<T>(key)` / `dismiss_notification_by_id`（自动消失由 App 按
//! [`Notification::should_autohide`] 统一 `spawn` 计时，不依赖通知层窗口激活倒计时）。
//! 这样组件与 gpui-component 的 `Root`/`WindowExt` 完全解耦（#9/#11 落地即彻底断开；
//! `WindowExt` 现已确认全仓零引用，随 #9 一并关闭）。

use std::any::TypeId;

use gpui::{
    App, ElementId, Hsla, InteractiveElement, ParentElement, SharedString, Stateful, Styled, Window,
    div, prelude::FluentBuilder as _, px,
};

use crate::ui::theme::{ColorScheme, Theme};

/// 通知类型（决定卡片左侧色点）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotificationKind {
    /// 错误/失败。
    Error,
}

impl NotificationKind {
    /// 类型强调色：全部取 `ColorScheme` 语义字段。
    fn accent(&self, colors: &ColorScheme) -> Hsla {
        match self {
            NotificationKind::Error => colors.error.into(),
        }
    }
}

/// 一条通知数据（构建器模式）。标识 = 类型 `T` + 唯一 `key`，用于精确移除。
#[derive(Clone)]
pub struct Notification {
    id_type: TypeId,
    key: ElementId,
    title: SharedString,
    message: SharedString,
    kind: NotificationKind,
    /// 是否自动消失（默认 true：5s 后由 App 统一调度移除；false = 粘性，直到
    /// 点击关闭 / 同 key 替换 / 程序移除）。
    autohide: bool,
}

impl Default for Notification {
    fn default() -> Self {
        Self::new()
    }
}

impl Notification {
    pub fn new() -> Self {
        Self {
            id_type: TypeId::of::<()>(),
            key: ElementId::from(0usize),
            title: SharedString::default(),
            message: SharedString::default(),
            kind: NotificationKind::Error,
            autohide: true,
        }
    }

    /// 用类型 + 唯一 key 标识（`remove_notification1::<T>(key)` 精确移除）。
    pub fn id1<T: 'static>(mut self, key: impl Into<ElementId>) -> Self {
        self.id_type = TypeId::of::<T>();
        self.key = key.into();
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    pub fn message(mut self, message: impl Into<SharedString>) -> Self {
        self.message = message.into();
        self
    }

    pub fn with_type(mut self, kind: NotificationKind) -> Self {
        self.kind = kind;
        self
    }

    /// 设置是否自动消失（默认 true；false = 粘性直到点击/替换/程序移除）。
    pub fn autohide(mut self, autohide: bool) -> Self {
        self.autohide = autohide;
        self
    }

    /// 是否应由 App 自动计时移除（getter 与构建器 [`Self::autohide`] 区分命名）。
    pub fn should_autohide(&self) -> bool {
        self.autohide
    }

    pub fn id_type(&self) -> TypeId {
        self.id_type
    }

    pub fn key(&self) -> &ElementId {
        &self.key
    }

    /// 供 App（含测试）读取文案（构建器方法同命名为史，故用 `_str` 后缀区分）。
    pub fn title_str(&self) -> &SharedString {
        &self.title
    }

    pub fn message_str(&self) -> &SharedString {
        &self.message
    }

    /// 卡片外观：左侧类型色点 + 标题 +（可选）多行消息。
    ///
    /// 不含关闭交互——关闭由 App 用 [`Notification::id_type`] + [`Notification::key`] 接线，
    /// 在返回的 `Stateful` 上 `.on_click(...)` 即可。
    pub fn render_card(&self, _window: &mut Window, cx: &mut App) -> Stateful<gpui::Div> {
        let colors = Theme::global(cx).colors;
        let is_dark = Theme::global(cx).is_dark();
        let accent = self.kind.accent(&colors);
        let surface: Hsla = colors.surface.into();
        let fg: Hsla = colors.fg.into();
        let border: Hsla = colors.border.into();
        // 浮层投影底色 = 主题 card_shadow（默认不透明黑，与旧散值 hsla(0,0,0,α) 逐通道同值）。
        let shadow_base: Hsla = colors.card_shadow.into();

        div()
            .id(self.key.clone())
            .cursor_pointer()
            // 卡片自身遮挡：卡片区域滚轮/点击不穿透到下层编辑器（通知层整窗 layer 不加
            // occlude，空白区域不锁死滚轮）。
            .occlude()
            .flex()
            .flex_col()
            .w(px(320.))
            .px_3()
            .py_2()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(8.), shadow_base.opacity(0.20))
                    .blur_radius(px(14.)),
                gpui::BoxShadow::new(px(0.), px(2.), shadow_base.opacity(0.14))
                    .blur_radius(px(4.)),
            ])
            .bg(surface.opacity(if is_dark {
                crate::ui::theme::FLOAT_ACRYLIC_ALPHA_DARK
            } else {
                crate::ui::theme::FLOAT_ACRYLIC_ALPHA_LIGHT
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().rounded_full().w(px(8.)).h(px(8.)).bg(accent))
                    .child(self.title.clone()),
            )
            .when(!self.message.is_empty(), |this| {
                this.child(
                    div()
                        // 必须是「块级」而非 flex：flex 行内文本按内容宽布局、不感知
                        // 受限宽度 → 长消息不换行、溢出卡片。块级 + whitespace_normal 在
                        // flex_col 拉伸出的有限宽内按断点（含路径 \ / 等）自动换行。
                        .text_size(px(13.))
                        .text_color(fg.opacity(0.82))
                        .whitespace_normal()
                        .child(self.message.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Marker;

    #[test]
    fn builder_sets_fields_and_key_identity() {
        let key = ElementId::from("open-fail-1");
        let n = Notification::new()
            .id1::<Marker>(key.clone())
            .title("打开失败")
            .message("无法读取文件") 
            .with_type(NotificationKind::Error)
            .autohide(false);

        assert_eq!(n.id_type(), TypeId::of::<Marker>());
        assert_eq!(n.key(), &key);
        assert_eq!(n.kind, NotificationKind::Error);
        assert_eq!(n.title.as_ref(), "打开失败");
        assert_eq!(n.message.as_ref(), "无法读取文件");
        assert!(!n.should_autohide(), ".autohide(false) 应为粘性");
    }

    #[test]
    fn autohide_defaults_true_and_builder_sets_value() {
        assert!(
            Notification::new().should_autohide(),
            "默认应自动消失（与 docs/architecture.md 的 5s 自动消失一致）"
        );
        assert!(
            Notification::new().autohide(true).should_autohide(),
            ".autohide(true) 应显式开启自动消失"
        );
        assert!(
            !Notification::new().autohide(false).should_autohide(),
            ".autohide(false) 应关闭自动消失"
        );
    }

    #[test]
    fn distinct_keys_are_distinct_identity() {
        let a = Notification::new().id1::<Marker>(ElementId::from("k1"));
        let b = Notification::new().id1::<Marker>(ElementId::from("k2"));
        assert!(a.key() != b.key());
        assert_eq!(a.id_type(), b.id_type(), "同类型不同 key 应可并存");
    }
}
