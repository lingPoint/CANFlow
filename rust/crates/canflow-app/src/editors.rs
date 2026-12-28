//! DBC mapping and signal picking, matching the Python 3.1.4 dialogs.
//!
//! The panels use GPUI Kit Dialog, Input, List, Select, and Table. File
//! picking still uses the system dialog after the user chooses a channel.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use canflow_core::project::{self, SignalGroup};
use canflow_core::signal::SignalKey;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::Dialog,
    h_flex,
    input::{Input, InputEvent, InputState},
    list::{List, ListDelegate, ListItem, ListState},
    scroll::ScrollableElement as _,
    select::{Select, SelectEvent, SelectState},
    table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow},
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _,
};
use gpui_kit::{
    div, prelude::*, px, App, Context, Div, Entity, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, SharedString, Stateful, Styled, Subscription, Task,
    WeakEntity, Window,
};

use crate::view::AnalysisWindow;

#[derive(Clone, Debug)]
struct SignalEntry {
    key: SignalKey,
    checked: bool,
    unresolved: bool,
}

impl SignalEntry {
    fn label(&self) -> String {
        if self.unresolved {
            format!("[未解析] {}", self.key.label())
        } else {
            self.key.label()
        }
    }
}

pub struct SignalListDelegate {
    view: WeakEntity<AnalysisWindow>,
    entries: Vec<SignalEntry>,
    filtered: Vec<usize>,
    selected_index: Option<IndexPath>,
    query: String,
}

impl SignalListDelegate {
    fn new(view: WeakEntity<AnalysisWindow>) -> Self {
        Self {
            view,
            entries: Vec::new(),
            filtered: Vec::new(),
            selected_index: None,
            query: String::new(),
        }
    }

    fn apply_filter(&mut self, query: &str) {
        self.query = query.to_string();
        let query = query.to_lowercase();
        self.filtered = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| query.is_empty() || entry.label().to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        if self
            .selected_index
            .is_some_and(|ix| ix.row >= self.filtered.len())
        {
            self.selected_index = None;
        }
    }
}

impl ListDelegate for SignalListDelegate {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.apply_filter(query);
        Task::ready(())
    }

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.filtered.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let entry_index = *self.filtered.get(ix.row)?;
        let entry = self.entries.get(entry_index)?.clone();
        let view = self.view.clone();
        let key = entry.key.clone();
        let checked = entry.checked;
        let label = entry.label();
        Some(
            ListItem::new(ix)
                .selected(Some(ix) == self.selected_index)
                .accessibility_label(label.clone())
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(
                            Checkbox::new(SharedString::from(format!(
                                "sig-{}",
                                entry.key.storage_key()
                            )))
                            .checked(checked)
                            .accessibility_label(label.clone())
                            .on_change({
                                let view = view.clone();
                                let key = key.clone();
                                move |next, _, cx| {
                                    toggle_signal(&view, &key, *next, cx);
                                }
                            }),
                        )
                        .child(div().text_sm().child(label)),
                )
                .on_click({
                    let view = view.clone();
                    move |_, _, cx| {
                        toggle_signal(&view, &key, !checked, cx);
                    }
                }),
        )
    }

    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.selected_index = ix;
        cx.notify();
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        div()
            .p(px(12.0))
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("没有匹配的信号")
    }
}

fn toggle_signal(view: &WeakEntity<AnalysisWindow>, key: &SignalKey, checked: bool, cx: &mut App) {
    let _ = view.update(cx, |this, cx| {
        this.session.set_signal_checked(key, checked);
        this.refresh_signal_list(cx);
        this.note_result(Ok(()));
        cx.notify();
    });
}

pub struct Dialogs {
    pub extra: BTreeSet<u16>,
    pub recent: Vec<PathBuf>,
    pub selected_channel: Option<u16>,
    pub groups: Vec<SignalGroup>,
    pub group_index: usize,
    pub notice: String,
    pub channel_input: Entity<InputState>,
    pub group_name_input: Entity<InputState>,
    pub signal_list: Entity<ListState<SignalListDelegate>>,
    pub group_select: Entity<SelectState<Vec<SharedString>>>,
    _subscriptions: Vec<Subscription>,
}

impl Dialogs {
    pub fn new(window: &mut Window, cx: &mut Context<AnalysisWindow>) -> Self {
        let mut dialogs = Self {
            extra: BTreeSet::new(),
            recent: read_lines(&config_dir().join("recent-dbcs.txt")),
            selected_channel: None,
            groups: Vec::new(),
            group_index: 0,
            notice: String::new(),
            channel_input: cx.new(|cx| InputState::new(window, cx).placeholder("CAN 通道号")),
            group_name_input: cx.new(|cx| InputState::new(window, cx).placeholder("信号组名称")),
            signal_list: {
                let view = cx.weak_entity();
                cx.new(|cx| {
                    ListState::new(SignalListDelegate::new(view), window, cx).searchable(true)
                })
            },
            group_select: cx.new(|cx| {
                SelectState::new(Vec::<SharedString>::new(), None, window, cx)
            }),
            _subscriptions: Vec::new(),
        };
        match project::load_signal_group_library(&library_path()) {
            Ok(groups) => dialogs.groups = groups,
            Err(error) => dialogs.notice = error.to_string(),
        }
        dialogs.sync_group_select(window, cx);
        let channel_input = dialogs.channel_input.clone();
        dialogs._subscriptions.push(cx.subscribe_in(
            &channel_input,
            window,
            |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_channel(window, cx);
                }
            },
        ));
        let group_name_input = dialogs.group_name_input.clone();
        dialogs._subscriptions.push(cx.subscribe_in(
            &group_name_input,
            window,
            |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_group_name(window, cx);
                }
            },
        ));
        let group_select = dialogs.group_select.clone();
        dialogs._subscriptions.push(cx.subscribe_in(
            &group_select,
            window,
            |this, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(name)) = event {
                    if let Some(index) = this
                        .dialogs
                        .groups
                        .iter()
                        .position(|group| group.name == name.as_ref())
                    {
                        this.dialogs.group_index = index;
                    }
                    cx.notify();
                }
                let _ = window;
            },
        ));
        dialogs
    }

    fn current_group(&self) -> Option<&SignalGroup> {
        self.groups.get(self.group_index)
    }

    fn persist_groups(&mut self) -> Result<(), String> {
        project::save_signal_group_library(&library_path(), self.groups.clone())
            .map_err(|error| error.to_string())
    }

    fn remember(&mut self, path: PathBuf) {
        let text = path.to_string_lossy().to_string();
        self.recent
            .retain(|item| !item.to_string_lossy().eq_ignore_ascii_case(&text));
        self.recent.insert(0, path);
        self.recent.truncate(10);
        let _ = std::fs::create_dir_all(config_dir());
        let body = self
            .recent
            .iter()
            .map(|item| item.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let _ = std::fs::write(config_dir().join("recent-dbcs.txt"), body);
    }

    fn group_names(&self) -> Vec<SharedString> {
        self.groups
            .iter()
            .map(|group| SharedString::from(group.name.clone()))
            .collect()
    }

    fn sync_group_select(&self, window: &mut Window, cx: &mut Context<AnalysisWindow>) {
        let names = self.group_names();
        let selected = if names.is_empty() {
            None
        } else {
            Some(IndexPath::default().row(self.group_index.min(names.len() - 1)))
        };
        self.group_select.update(cx, |state, cx| {
            state.set_items(names, window, cx);
            state.set_selected_index(selected, window, cx);
        });
    }
}

impl AnalysisWindow {
    pub(crate) fn open_mapping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.selected_channel.is_none() {
            self.dialogs.selected_channel = self
                .session
                .channel_rows(&self.dialogs.extra)
                .first()
                .map(|row| row.channel);
        }
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            mapping_dialog(dialog, &view, window, cx)
        });
    }

    pub(crate) fn open_signals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_signal_list(cx);
        self.dialogs.sync_group_select(window, cx);
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            signals_dialog(dialog, &view, window, cx)
        });
    }

    pub(crate) fn refresh_signal_list(&mut self, cx: &mut Context<Self>) {
        let available = self.session.available.clone();
        let selected = self.session.signal_refs.clone();
        self.dialogs.signal_list.update(cx, |list, cx| {
            let delegate = list.delegate_mut();
            let mut entries: Vec<SignalEntry> = available
                .iter()
                .map(|key| SignalEntry {
                    key: key.clone(),
                    checked: selected.iter().any(|item| &item.key == key),
                    unresolved: false,
                })
                .collect();
            for reference in &selected {
                if available.iter().any(|key| key == &reference.key) {
                    continue;
                }
                entries.push(SignalEntry {
                    key: reference.key.clone(),
                    checked: true,
                    unresolved: true,
                });
            }
            delegate.entries = entries;
            let query = delegate.query.clone();
            delegate.apply_filter(&query);
            cx.notify();
        });
    }

    fn open_channel_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self
            .session
            .channel_rows(&self.dialogs.extra)
            .last()
            .map(|row| row.channel.saturating_add(1))
            .unwrap_or(0);
        self.dialogs.channel_input.update(cx, |input, cx| {
            input.set_value(next.to_string(), window, cx);
        });
        let view = cx.weak_entity();
        let input = self.dialogs.channel_input.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            prompt_dialog(
                dialog,
                "新增通道",
                "CAN 通道号",
                &input,
                &view,
                window,
                cx,
                |this, window, cx| this.commit_channel(window, cx),
            )
        });
    }

    fn open_group_name_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.signal_refs.is_empty() {
            self.session.note = "请先选择至少一个信号".into();
            self.note_result(Ok(()));
            cx.notify();
            return;
        }
        let suggested = self
            .dialogs
            .current_group()
            .map(|group| group.name.clone())
            .unwrap_or_default();
        self.dialogs.group_name_input.update(cx, |input, cx| {
            input.set_value(suggested, window, cx);
        });
        let view = cx.weak_entity();
        let input = self.dialogs.group_name_input.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            prompt_dialog(
                dialog,
                "保存为信号组",
                "信号组名称",
                &input,
                &view,
                window,
                cx,
                |this, window, cx| this.commit_group_name(window, cx),
            )
        });
    }

    fn commit_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.dialogs.channel_input.read(cx).value();
        let Ok(channel) = text.parse::<u16>() else {
            self.session.note = "通道号不是 0 到 65535 的整数".into();
            self.note_result(Ok(()));
            cx.notify();
            return;
        };
        self.dialogs.extra.insert(channel);
        self.dialogs.selected_channel = Some(channel);
        self.session.note = format!("已加入通道 {channel}");
        self.note_result(Ok(()));
        window.close_dialog(cx);
        cx.notify();
    }

    fn commit_group_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.dialogs.group_name_input.read(cx).value();
        let name = name.trim();
        if name.is_empty() {
            self.session.note = "请填写信号组名称".into();
            self.note_result(Ok(()));
            cx.notify();
            return;
        }
        if self.session.signal_refs.is_empty() {
            self.session.note = "请先选择至少一个信号".into();
            self.note_result(Ok(()));
            cx.notify();
            return;
        }
        let group = SignalGroup::new(name, self.session.selection_refs());
        let replaced = self
            .dialogs
            .groups
            .iter()
            .position(|item| item.name.eq_ignore_ascii_case(name));
        if let Some(index) = replaced {
            self.dialogs.groups[index] = group;
            self.dialogs.group_index = index;
            self.dialogs.notice = format!("已覆盖信号组 {name}");
        } else {
            self.dialogs.groups.push(group);
            self.dialogs.group_index = self.dialogs.groups.len() - 1;
            self.dialogs.notice = format!("已保存信号组 {name}");
        }
        if let Err(error) = self.dialogs.persist_groups() {
            self.session.note = error;
        } else {
            self.session.note = self.dialogs.notice.clone();
        }
        self.dialogs.sync_group_select(window, cx);
        self.note_result(Ok(()));
        window.close_dialog(cx);
        cx.notify();
    }
}

const CHANNEL_COLUMN: Pixels = px(100.0);
const MATCH_COLUMN: Pixels = px(160.0);

/// A column of the DBC table that keeps its width on every row.
fn fixed_column<T: Styled>(cell: T, width: Pixels) -> T {
    cell.w(width).min_w(width).flex_none().overflow_hidden()
}

/// The DBC column takes the width left between the fixed columns.
fn flexible_column<T: Styled>(cell: T) -> T {
    cell.flex_1().min_w_0().overflow_hidden()
}

fn single_line(text: String) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .truncate()
        .child(text)
}

fn path_line(path: String) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(path)
}

fn path_tooltip(path: String) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView + 'static {
    move |window, cx| {
        Tooltip::new(path.clone())
            .max_w(px(560.0))
            .build(window, cx)
    }
}

fn mapping_dialog(
    dialog: Dialog,
    view: &WeakEntity<AnalysisWindow>,
    _window: &mut Window,
    cx: &mut App,
) -> Dialog {
    let Some(entity) = view.upgrade() else {
        return dialog;
    };
    let window_view = entity.read(cx);
    let rows = window_view.session.channel_rows(&window_view.dialogs.extra);
    let selected = window_view.dialogs.selected_channel;
    let recent = window_view.dialogs.recent.clone();
    let muted = cx.theme().muted_foreground;
    let accent = cx.theme().accent;
    let mut body = TableBody::new();
    for row in rows {
        let channel = row.channel;
        let on = selected == Some(channel);
        let label = if row.in_blf {
            format!("{channel} · BLF")
        } else {
            channel.to_string()
        };
        let view = view.clone();
        body = body.child(
            TableRow::new()
                .id(("dbc-row", channel as usize))
                .flex_shrink_0()
                .when(on, |this| this.bg(accent))
                .child(
                    fixed_column(TableCell::new(), CHANNEL_COLUMN).child(click_label(
                        ("dbc-ch", channel as usize),
                        label,
                        channel,
                        view.clone(),
                    )),
                )
                .child(flexible_column(TableCell::new()).child(dbc_label(
                    row.dbc_label,
                    row.dbc_tip,
                    muted,
                    channel,
                    view.clone(),
                )))
                .child(
                    fixed_column(TableCell::new(), MATCH_COLUMN).child(click_label(
                        ("dbc-match", channel as usize),
                        row.match_text,
                        channel,
                        view,
                    )),
                ),
        );
    }
    let mut recent_col = v_flex().w_full().flex_shrink_0().gap(px(4.0));
    if recent.is_empty() {
        recent_col = recent_col.child(div().text_sm().text_color(muted).child("最近 DBC：暂无"));
    } else {
        recent_col = recent_col.child(div().text_sm().text_color(muted).child("最近 DBC"));
        let mut recent_list = v_flex().w_full().gap(px(2.0));
        for (index, path) in recent.into_iter().enumerate() {
            let exists = path.is_file();
            let shown = path.display().to_string();
            let view = view.clone();
            recent_list = recent_list.child(
                div()
                    .id(("recent-dbc", index))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(cx.theme().radius)
                    .text_sm()
                    .text_color(if exists {
                        cx.theme().foreground
                    } else {
                        muted
                    })
                    .cursor_pointer()
                    .child(path_line(shown.clone()))
                    .tooltip(path_tooltip(shown))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            assign_recent(this, index);
                            cx.notify();
                        });
                        let _ = window;
                    }),
            );
        }
        recent_col = recent_col.child(
            recent_list
                .max_h(px(120.0))
                .flex_shrink_0()
                .overflow_y_scrollbar()
                .id("recent-dbc-list"),
        );
    }
    let view_add = view.clone();
    let view_assign = view.clone();
    let view_remove = view.clone();
    let view_close = view.clone();
    dialog
        .title("配置 DBC")
        .w(px(720.0))
        .overlay_closable(false)
        .keyboard(true)
        .child(
            v_flex()
                .w_full()
                .flex_shrink_0()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(muted)
                        .child("为当前分析窗口的 CAN 通道指定 DBC；未配置的通道仍可查看原始报文。"),
                )
                .child(
                    div().flex_shrink_0().text_xs().text_color(muted).child(
                        "按当前 BLF 中不同报文 ID 统计，区分标准帧和扩展帧；匹配率不能证明信号值解析正确。",
                    ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .max_h(px(280.0))
                        .flex_shrink_0()
                        .child(
                            Table::new()
                                .id("dbc-table")
                                .small()
                                .flex_shrink_0()
                                .child(
                                    TableHeader::new().child(
                                        TableRow::new()
                                            .child(
                                                fixed_column(TableHead::new(), CHANNEL_COLUMN)
                                                    .child("通道"),
                                            )
                                            .child(flexible_column(TableHead::new()).child("DBC"))
                                            .child(
                                                fixed_column(TableHead::new(), MATCH_COLUMN)
                                                    .child("报文匹配率"),
                                            ),
                                    ),
                                )
                                .child(body),
                        )
                        .overflow_y_scrollbar()
                        .id("dbc-table-scroll"),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap(px(6.0))
                        .child(Button::new("add-channel").small().label("新增通道").on_click(
                            move |_, window, cx| {
                                let _ = view_add.update(cx, |this, cx| {
                                    this.open_channel_prompt(window, cx);
                                });
                            },
                        ))
                        .child(Button::new("assign-dbc").small().label("指定 DBC").on_click(
                            move |_, _, cx| {
                                let _ = view_assign.update(cx, |this, cx| {
                                    assign_picked_dbc(this);
                                    cx.notify();
                                });
                            },
                        ))
                        .child(Button::new("remove-map").small().label("删除映射").on_click(
                            move |_, _, cx| {
                                let _ = view_remove.update(cx, |this, cx| {
                                    if let Some(channel) = this.dialogs.selected_channel {
                                        this.session.remove_channel(channel);
                                        this.dialogs.extra.remove(&channel);
                                        this.note_result(Ok(()));
                                    } else {
                                        this.session.note = "请先选择一个通道".into();
                                        this.note_result(Ok(()));
                                    }
                                    cx.notify();
                                });
                            },
                        )),
                )
                .child(recent_col),
        )
        .footer(
            Button::new("close-dbc")
                .label("关闭")
                .on_click(move |_, window, cx| {
                    let _ = view_close.update(cx, |_, cx| cx.notify());
                    window.close_dialog(cx);
                }),
        )
}

fn select_channel_area(
    id: impl Into<gpui_kit::ElementId>,
    channel: u16,
    view: WeakEntity<AnalysisWindow>,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                this.dialogs.selected_channel = Some(channel);
                cx.notify();
            });
        })
}

fn click_label(
    id: impl Into<gpui_kit::ElementId>,
    text: String,
    channel: u16,
    view: WeakEntity<AnalysisWindow>,
) -> impl IntoElement {
    select_channel_area(id, channel, view).child(single_line(text))
}

fn dbc_label(
    name: String,
    path: String,
    muted: Hsla,
    channel: u16,
    view: WeakEntity<AnalysisWindow>,
) -> impl IntoElement {
    select_channel_area(("dbc-file", channel as usize), channel, view)
        .child(single_line(name))
        .when(!path.is_empty(), |this| {
            this.child(path_line(path.clone()).text_xs().text_color(muted))
                .tooltip(path_tooltip(path))
        })
}

fn signals_dialog(
    dialog: Dialog,
    view: &WeakEntity<AnalysisWindow>,
    _window: &mut Window,
    cx: &mut App,
) -> Dialog {
    let Some(entity) = view.upgrade() else {
        return dialog;
    };
    let window_view = entity.read(cx);
    let total_available = window_view.session.available.len();
    let chosen = window_view.session.signal_refs.len();
    let names: Vec<String> = window_view
        .session
        .signal_refs
        .iter()
        .map(|item| item.key.name.clone())
        .collect();
    let summary = if names.is_empty() {
        "当前未选择信号".to_string()
    } else {
        let mut preview = names.iter().take(3).cloned().collect::<Vec<_>>().join(" · ");
        if names.len() > 3 {
            preview.push_str(&format!("  等 {} 个信号", names.len()));
        }
        format!("当前已选  {preview}")
    };
    let notice = window_view.dialogs.notice.clone();
    let list = window_view.dialogs.signal_list.clone();
    let select = window_view.dialogs.group_select.clone();
    let muted = cx.theme().muted_foreground;
    let view_replace = view.clone();
    let view_append = view.clone();
    let view_save = view.clone();
    let view_delete = view.clone();
    let view_import = view.clone();
    let view_export = view.clone();
    let view_close = view.clone();
    dialog
        .title("添加信号")
        .w(px(800.0))
        .child(
            v_flex()
                .gap(px(8.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("勾选自动生效；新增信号会在后台加载并优先显示当前区域。"),
                )
                .child(div().text_sm().child(format!(
                    "可用信号 {total_available}  ·  {chosen} 个已选"
                )))
                .child(
                    div().h(px(280.0)).child(
                        List::new(&list)
                            .search_placeholder("搜索信号 / 报文 ID")
                            .flex_1(),
                    ),
                )
                .child(div().text_sm().text_color(muted).child(summary))
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .items_center()
                        .child(div().flex_1().child(Select::new(&select).placeholder("暂无信号组")))
                        .child(Button::new("replace-group").small().label("替换").on_click(
                            move |_, window, cx| {
                                let _ = view_replace.update(cx, |this, cx| {
                                    apply_current_group(this, false);
                                    this.refresh_signal_list(cx);
                                    cx.notify();
                                });
                                let _ = window;
                            },
                        ))
                        .child(Button::new("append-group").small().label("追加").on_click(
                            move |_, window, cx| {
                                let _ = view_append.update(cx, |this, cx| {
                                    apply_current_group(this, true);
                                    this.refresh_signal_list(cx);
                                    cx.notify();
                                });
                                let _ = window;
                            },
                        )),
                )
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .child(
                            Button::new("save-group")
                                .small()
                                .label("保存为信号组")
                                .on_click(move |_, window, cx| {
                                    let _ = view_save.update(cx, |this, cx| {
                                        this.open_group_name_prompt(window, cx);
                                    });
                                }),
                        )
                        .child(Button::new("delete-group").small().label("删除组").on_click(
                            move |_, window, cx| {
                                let _ = view_delete.update(cx, |this, cx| {
                                    delete_current_group(this, window, cx);
                                    cx.notify();
                                });
                            },
                        ))
                        .child(Button::new("import-group").small().label("导入组").on_click(
                            move |_, window, cx| {
                                let _ = view_import.update(cx, |this, cx| {
                                    import_group_file(this, window, cx);
                                    cx.notify();
                                });
                            },
                        ))
                        .child(Button::new("export-group").small().label("导出组").on_click(
                            move |_, _, cx| {
                                let _ = view_export.update(cx, |this, cx| {
                                    export_group_file(this);
                                    cx.notify();
                                });
                            },
                        )),
                )
                .child(div().text_sm().text_color(cx.theme().warning).child(notice)),
        )
        .footer(
            Button::new("close-signals")
                .label("关闭")
                .on_click(move |_, window, cx| {
                    let _ = view_close.update(cx, |_, cx| cx.notify());
                    window.close_dialog(cx);
                }),
        )
}

fn prompt_dialog(
    dialog: Dialog,
    title: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
    view: &WeakEntity<AnalysisWindow>,
    window: &mut Window,
    cx: &mut App,
    commit: fn(&mut AnalysisWindow, &mut Window, &mut Context<AnalysisWindow>),
) -> Dialog {
    let view_ok = view.clone();
    let view_cancel = view.clone();
    let _ = window;
    let _ = cx;
    dialog
        .title(title)
        .w(px(360.0))
        .child(
            v_flex()
                .gap(px(8.0))
                .child(div().text_sm().child(label))
                .child(Input::new(input)),
        )
        .footer(
            h_flex()
                .gap(px(6.0))
                .child(
                    Button::new("prompt-cancel")
                        .label("取消")
                        .on_click(move |_, window, cx| {
                            let _ = view_cancel.update(cx, |_, cx| cx.notify());
                            window.close_dialog(cx);
                        }),
                )
                .child(
                    Button::new("prompt-ok")
                        .primary()
                        .label("确定")
                        .on_click(move |_, window, cx| {
                            let _ = view_ok.update(cx, |this, cx| commit(this, window, cx));
                        }),
                ),
        )
}

fn assign_picked_dbc(window: &mut AnalysisWindow) {
    let Some(channel) = window.dialogs.selected_channel else {
        window.session.note = "请先选择一个通道".into();
        window.note_result(Ok(()));
        return;
    };
    let mut picker = rfd::FileDialog::new()
        .set_title("选择 DBC")
        .add_filter("DBC", &["dbc"]);
    if let Some(parent) = window.dialogs.recent.first().and_then(|path| path.parent()) {
        picker = picker.set_directory(parent);
    }
    let Some(path) = picker.pick_file() else {
        return;
    };
    finish_assign(window, channel, path);
}

fn assign_recent(window: &mut AnalysisWindow, index: usize) {
    let Some(channel) = window.dialogs.selected_channel else {
        window.session.note = "请先选择一个通道".into();
        window.note_result(Ok(()));
        return;
    };
    let Some(path) = window.dialogs.recent.get(index).cloned() else {
        return;
    };
    if !path.is_file() {
        window.session.note = format!("文件不存在：{}", path.display());
        window.note_result(Ok(()));
        return;
    }
    finish_assign(window, channel, path);
}

fn finish_assign(window: &mut AnalysisWindow, channel: u16, path: PathBuf) {
    let result = window.session.assign_dbc(channel, &path, false);
    if result.is_ok() {
        window.dialogs.extra.remove(&channel);
        window.dialogs.remember(path);
    }
    window.note_result(result);
}

fn apply_current_group(window: &mut AnalysisWindow, append: bool) {
    let Some(group) = window.dialogs.current_group().cloned() else {
        window.session.note = "请先选择信号组".into();
        window.note_result(Ok(()));
        return;
    };
    window.dialogs.notice = window.session.apply_group(&group, append);
    window.note_result(Ok(()));
}

fn delete_current_group(
    window: &mut AnalysisWindow,
    host: &mut Window,
    cx: &mut Context<AnalysisWindow>,
) {
    if window.dialogs.groups.is_empty() {
        window.session.note = "没有可删除的信号组".into();
        window.note_result(Ok(()));
        return;
    }
    let index = window
        .dialogs
        .group_index
        .min(window.dialogs.groups.len() - 1);
    let name = window.dialogs.groups.remove(index).name;
    if window.dialogs.group_index >= window.dialogs.groups.len() {
        window.dialogs.group_index = window.dialogs.groups.len().saturating_sub(1);
    }
    window.dialogs.notice = match window.dialogs.persist_groups() {
        Ok(()) => format!("已删除信号组 {name}"),
        Err(error) => error,
    };
    window.session.note = window.dialogs.notice.clone();
    window.dialogs.sync_group_select(host, cx);
    window.note_result(Ok(()));
}

fn import_group_file(
    window: &mut AnalysisWindow,
    host: &mut Window,
    cx: &mut Context<AnalysisWindow>,
) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("导入信号组")
        .add_filter("CANFlow 信号组", &["json"])
        .pick_file()
    else {
        return;
    };
    match project::load_signal_group(&path) {
        Ok(group) => {
            let name = group.name.clone();
            if let Some(index) = window
                .dialogs
                .groups
                .iter()
                .position(|item| item.name == name)
            {
                window.dialogs.groups[index] = group;
                window.dialogs.group_index = index;
                window.dialogs.notice = format!("已覆盖信号组 {name}");
            } else {
                window.dialogs.groups.push(group);
                window.dialogs.group_index = window.dialogs.groups.len() - 1;
                window.dialogs.notice = format!("已导入 {name}");
            }
            if let Err(error) = window.dialogs.persist_groups() {
                window.dialogs.notice = error;
            }
            window.session.note = window.dialogs.notice.clone();
            window.dialogs.sync_group_select(host, cx);
            window.note_result(Ok(()));
        }
        Err(error) => {
            window.session.note = error.to_string();
            window.note_result(Err(error.to_string()));
        }
    }
}

fn export_group_file(window: &mut AnalysisWindow) {
    let Some(group) = window.dialogs.current_group().cloned() else {
        window.session.note = "请先选择信号组".into();
        window.note_result(Ok(()));
        return;
    };
    let Some(path) = rfd::FileDialog::new()
        .set_title("导出信号组")
        .set_file_name(format!("{}.canflow-signals.json", group.name))
        .add_filter("CANFlow 信号组", &["json"])
        .save_file()
    else {
        return;
    };
    let path = if path
        .to_string_lossy()
        .to_ascii_lowercase()
        .ends_with(".canflow-signals.json")
    {
        path
    } else {
        PathBuf::from(format!("{}.canflow-signals.json", path.display()))
    };
    let result = project::save_signal_group(&path, &group).map_err(|error| error.to_string());
    window.note_result(result);
}

fn config_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("canflow-rs");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config").join("canflow-rs");
        }
    }
    std::env::temp_dir().join("canflow-rs")
}

fn library_path() -> PathBuf {
    config_dir().join("signal-groups.json")
}

fn read_lines(path: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .take(10)
        .collect()
}
