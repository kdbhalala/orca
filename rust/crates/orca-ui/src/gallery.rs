//! Design-system primitives showcase view for offscreen visual verification.

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};

use crate::icons::LucideIcon;
use crate::platform::PlatformKind;
use crate::primitives::badge::{Badge, BadgeVariant};
use crate::primitives::button::{Button, ButtonSize, ButtonVariant};
use crate::primitives::dialog::{Dialog, DialogSurface, SecuritySurface};
use crate::primitives::input::{Input, InputDensity};
use crate::primitives::menu::{ContextMenu, DropdownMenu, MenuItem};
use crate::primitives::pane_card::{PaneCard, PaneSurfacePolarity};
use crate::primitives::popover::Popover;
use crate::primitives::scrollbar::{Scrollbar, ScrollbarVariant};
use crate::primitives::select::{Select, SelectOption};
use crate::primitives::settings_group::{SettingsGroup, SettingsRow};
use crate::primitives::shortcut::{ShortcutKeyCombo, ShortcutSize};
use crate::primitives::toast::Toast;
use crate::primitives::tooltip::Tooltip;
use crate::store::{ToastItem, ToastTone};
use crate::theme::OrcaTheme;

pub struct PrimitivesGallery;

impl PrimitivesGallery {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Default for PrimitivesGallery {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for PrimitivesGallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let sample_toast = ToastItem {
            id: "gallery-toast".into(),
            title: "Settings saved".into(),
            description: Some("Applied monochrome tokens from orca-theme.".into()),
            action_label: Some("Undo".into()),
            tone: ToastTone::Success,
            over_modal: false,
        };

        let left_col = div()
            .flex()
            .flex_1()
            .flex_col()
            .min_w_0()
            .gap(px(16.0))
            .child(section(
                "Buttons",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new("b-def", "Default")
                            .variant(ButtonVariant::Default)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-sec", "Secondary")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-out", "Outline")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-gho", "Ghost")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-ghi", "Inset")
                            .variant(ButtonVariant::GhostInset)
                            .selected(true)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-lnk", "Link")
                            .variant(ButtonVariant::Link)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::new("b-dst", "Delete")
                            .variant(ButtonVariant::Destructive)
                            .size(ButtonSize::Sm)
                            .build(&theme),
                    )
                    .child(
                        Button::icon("b-ico", LucideIcon::Settings)
                            .size(ButtonSize::IconSm)
                            .build(&theme),
                    ),
                &theme,
            ))
            .child(section(
                "Badges & Shortcut Combos",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Badge::new("Default")
                            .variant(BadgeVariant::Default)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("Secondary")
                            .variant(BadgeVariant::Secondary)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("Outline")
                            .variant(BadgeVariant::Outline)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("Success")
                            .variant(BadgeVariant::Success)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("Warning")
                            .variant(BadgeVariant::Warning)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("Error")
                            .variant(BadgeVariant::Destructive)
                            .build(&theme),
                    )
                    .child(
                        Badge::new("SSH")
                            .variant(BadgeVariant::HostContext)
                            .build(&theme),
                    )
                    .child(
                        ShortcutKeyCombo::from_binding("Mod+Shift+P", PlatformKind::MacOs)
                            .build(&theme),
                    )
                    .child(
                        ShortcutKeyCombo::from_binding("Mod+K", PlatformKind::MacOs)
                            .size(ShortcutSize::Compact)
                            .build(&theme),
                    )
                    .child(
                        ShortcutKeyCombo::from_binding("Mod+Shift+P", PlatformKind::Linux)
                            .size(ShortcutSize::Compact)
                            .build(&theme),
                    )
                    .child(
                        ShortcutKeyCombo::from_binding("Mod+Alt+ArrowLeft", PlatformKind::Windows)
                            .size(ShortcutSize::Compact)
                            .build(&theme),
                    ),
                &theme,
            ))
            .child(section(
                "Inputs & Select",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div().flex_1().child(
                                    Input::new("Search workspaces…")
                                        .leading_icon(LucideIcon::Search)
                                        .build(&theme),
                                ),
                            )
                            .child(
                                div().flex_1().child(
                                    Input::new("Branch name")
                                        .value("kdbhalala/rust-t73-ui")
                                        .focused(true)
                                        .build(&theme),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div().flex_1().child(
                                    Input::new("Invalid path")
                                        .value("/bad/path")
                                        .invalid(true)
                                        .density(InputDensity::Compact)
                                        .build(&theme),
                                ),
                            )
                            .child(
                                div().flex_1().child(
                                    Select::new("Dark (Default)")
                                        .compact(true)
                                        .open(true)
                                        .options([
                                            SelectOption::new("light", "Light", false),
                                            SelectOption::new("dark", "Dark (Default)", true),
                                        ])
                                        .build(&theme),
                                ),
                            ),
                    ),
                &theme,
            ))
            .child(section(
                "SettingsGroup",
                SettingsGroup::new()
                    .title("Appearance")
                    .description("Monochrome density rules from docs/STYLEGUIDE.md.")
                    .collapsible(true, false)
                    .row(
                        SettingsRow::new(
                            "Color scheme",
                            div()
                                .w(px(140.0))
                                .child(Select::new("Dark").compact(true).build(&theme)),
                        )
                        .description("Matches :root and .dark tokens."),
                    )
                    .row(
                        SettingsRow::new(
                            "Reduced motion",
                            Badge::new("System")
                                .variant(BadgeVariant::CompactMuted)
                                .build(&theme),
                        )
                        .description("Respects OS accessibility preferences."),
                    )
                    .build(&theme),
                &theme,
            ));

        let right_col = div()
            .flex()
            .w(px(530.0))
            .flex_shrink_0()
            .flex_col()
            .gap(px(16.0))
            .child(section(
                "Menus, Popover & Tooltip",
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .child(
                        DropdownMenu::new()
                            .width(210.0)
                            .label("Actions")
                            .item(MenuItem::new("New terminal").icon(LucideIcon::Terminal).shortcut(["⌘", "T"]).highlighted(true))
                            .item(MenuItem::new("Open settings").icon(LucideIcon::Settings).shortcut(["⌘", ","]))
                            .separator()
                            .item(MenuItem::new("Close pane").icon(LucideIcon::X).destructive(true))
                            .build(&theme),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(10.0))
                            .child(
                                Popover::new()
                                    .width(240.0)
                                    .title("Quick host")
                                    .child(
                                        div()
                                            .text_size(px(theme.styleguide.subtext_font_px))
                                            .text_color(theme.muted_foreground())
                                            .child("Switch between local, SSH, and WSL."),
                                    )
                                    .build(&theme),
                            )
                            .child(Tooltip::new("Settings").shortcut(["⌘", ","]).build(&theme))
                            .child(
                                ContextMenu::new()
                                    .item(MenuItem::new("Split right").icon(LucideIcon::PanelRight))
                                    .build(&theme),
                            ),
                    ),
                &theme,
            ))
            .child(section(
                "Dialog (surface=\"security\") & SecuritySurface",
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.0))
                    .child(
                        Dialog::new("Approve plugin execution")
                            .surface(DialogSurface::Security)
                            .description("Host-owned tokens prevent plugin themes from restyling this prompt.")
                            .primary_action("Allow once")
                            .width(460.0)
                            .build(&theme),
                    )
                    .child(
                        SecuritySurface::new(
                            "Inline trust notice",
                            "Certificate fingerprint verified for relay-edge.",
                        )
                        .build(&theme),
                    ),
                &theme,
            ))
            .child(section(
                "PaneCard, Toast & Scrollbars",
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.0))
                    .child(
                        div().w(px(172.0)).h(px(110.0)).flex_shrink_0().child(
                            PaneCard::new("terminal")
                                .subtitle("zsh")
                                .leading_icon(LucideIcon::Terminal)
                                .focused(true)
                                .polarity(PaneSurfacePolarity::Editor)
                                .child(
                                    div()
                                        .text_size(px(theme.fonts().chat_code.px))
                                        .text_color(theme.foreground())
                                        .child("$ cargo test"),
                                )
                                .build(&theme),
                        ),
                    )
                    .child(Toast::new(&sample_toast).build(&theme))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .gap(px(8.0))
                            .child(Scrollbar::new(ScrollbarVariant::Sleek).height(90.0).build(&theme))
                            .child(Scrollbar::new(ScrollbarVariant::Editor).height(90.0).build(&theme))
                            .child(Scrollbar::new(ScrollbarVariant::WorktreeSidebar).height(90.0).build(&theme)),
                    ),
                &theme,
            ));

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.shell_frame())
            .p(px(20.0))
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(theme.styleguide.settings_heading_font_px))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground())
                            .child("Orca UI Primitives (orca-theme tokens)"),
                    )
                    .child(
                        Badge::new(if theme.is_dark() { "Dark" } else { "Light" })
                            .variant(BadgeVariant::Outline)
                            .build(&theme),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(18.0))
                    .child(left_col)
                    .child(right_col),
            )
    }
}

fn section(title: &'static str, content: impl IntoElement, theme: &OrcaTheme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(theme.styleguide.category_label_font_px))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground())
                .child(title.to_uppercase()),
        )
        .child(content)
        .into_any_element()
}
