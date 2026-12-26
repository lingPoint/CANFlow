//! DBC mapping and signal picking, matching the Python 3.1.4 dialogs.
//!
//! These are in-window panels. GPUI 0.2 has no Qt-style dialog widget, and the
//! file picker still uses the system dialog only after the user chooses a channel.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use canflow_core::project::{self, SignalGroup};
use canflow_core::signal::SignalKey;
use gpui_kit::{
    div, px, rgb, Context, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, StatefulInteractiveElement, Styled,
};

use crate::capture::CaptureSession;
use crate::view::{button, AnalysisWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Closed,
    Mapping,
    Signals,
}

#[derive(Clone, Debug)]
enum Prompt {
    Channel(String),
    GroupName(String),
}

pub struct Dialogs {
    kind: Kind,
    selected_channel: Option<u16>,
    extra: BTreeSet<u16>,
    recent: Vec<PathBuf>,
    query: String,
    group_index: usize,
    groups: Vec<SignalGroup>,
    prompt: Option<Prompt>,
    pub notice: String,
}

impl Dialogs {
    pub fn load() -> Self {
        let mut dialogs = Self {
            kind: Kind::Closed,
            selected_channel: None,
            extra: BTreeSet::new(),
            recent: read_lines(&config_dir().join("recent-dbcs.txt")),
            query: String::new(),
            group_index: 0,
            groups: Vec::new(),
            prompt: None,
            notice: String::new(),
        };
        match project::load_signal_group_library(&library_path()) {
            Ok(groups) => dialogs.groups = groups,
            Err(error) => dialogs.notice = error.to_string(),
        }
        dialogs
    }

    pub fn open_mapping(&mut self, session: &CaptureSession) {
        self.kind = Kind::Mapping;
        self.prompt = None;
        if self.selected_channel.is_none() {
            self.selected_channel = session
                .channel_rows(&self.extra)
                .first()
                .map(|row| row.channel);
        }
    }

    pub fn open_signals(&mut self) {
        self.kind = Kind::Signals;
        self.prompt = None;
        self.query.clear();
    }

    pub fn is_open(&self) -> bool {
        self.kind != Kind::Closed
    }

    /// Returns true when the analysis window should ignore the key.
    pub fn handle_key(&mut self, event: &KeyDownEvent, session: &mut CaptureSession) -> bool {
        if !self.is_open() {
            return false;
        }
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return false;
        }
        let key_owned = event.keystroke.key.to_ascii_lowercase();
        let key = key_owned.as_str();
        if key == "escape" {
            if self.prompt.take().is_some() {
                return true;
            }
            self.kind = Kind::Closed;
            return true;
        }
        if let Some(prompt) = self.prompt.clone() {
            self.edit_prompt(prompt, event, session);
            return true;
        }
        if self.kind == Kind::Signals {
            if key == "backspace" {
                self.query.pop();
            } else if let Some(ch) = typed_char(event) {
                self.query.push(ch);
            }
        }
        true
    }

    fn edit_prompt(&mut self, prompt: Prompt, event: &KeyDownEvent, session: &mut CaptureSession) {
        let key_owned = event.keystroke.key.to_ascii_lowercase();
        let key = key_owned.as_str();
        let mut text = match &prompt {
            Prompt::Channel(text) | Prompt::GroupName(text) => text.clone(),
        };
        if key == "backspace" {
            text.pop();
        } else if key == "enter" {
            self.commit_prompt(prompt, session);
            return;
        } else if let Some(ch) = typed_char(event) {
            if matches!(prompt, Prompt::Channel(_)) && !ch.is_ascii_digit() {
                return;
            }
            text.push(ch);
        } else {
            return;
        }
        self.prompt = Some(match prompt {
            Prompt::Channel(_) => Prompt::Channel(text),
            Prompt::GroupName(_) => Prompt::GroupName(text),
        });
    }

    fn commit_prompt(&mut self, prompt: Prompt, session: &mut CaptureSession) {
        match prompt {
            Prompt::Channel(text) => {
                self.prompt = None;
                let Ok(channel) = text.parse::<u16>() else {
                    session.note = "通道号不是 0 到 65535 的整数".into();
                    return;
                };
                self.extra.insert(channel);
                self.selected_channel = Some(channel);
                session.note = format!("已加入通道 {channel}");
            }
            Prompt::GroupName(text) => {
                self.prompt = None;
                let name = text.trim();
                if name.is_empty() {
                    session.note = "请填写信号组名称".into();
                    return;
                }
                if session.signal_refs.is_empty() {
                    session.note = "请先选择至少一个信号".into();
                    return;
                }
                let group = SignalGroup::new(name, session.selection_refs());
                let replaced = self
                    .groups
                    .iter()
                    .position(|item| item.name.eq_ignore_ascii_case(name));
                if let Some(index) = replaced {
                    self.groups[index] = group;
                    self.group_index = index;
                    self.notice = format!("已覆盖信号组 {name}");
                } else {
                    self.groups.push(group);
                    self.group_index = self.groups.len() - 1;
                    self.notice = format!("已保存信号组 {name}");
                }
                if let Err(error) = self.persist_groups() {
                    session.note = error;
                } else {
                    session.note = self.notice.clone();
                }
            }
        }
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
}

pub fn layer(window: &AnalysisWindow, cx: &mut Context<AnalysisWindow>) -> impl IntoElement {
    if !window.dialogs.is_open() {
        return div().id("editor-closed").w(px(0.0)).h(px(0.0));
    }
    let wide = window.dialogs.kind == Kind::Signals;
    div()
        .id("editor-backdrop")
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(0x0b0c0e))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.dialogs.kind = Kind::Closed;
                this.dialogs.prompt = None;
                cx.notify();
            }),
        )
        .child(panel(window, wide, cx))
}

fn panel(
    window: &AnalysisWindow,
    wide: bool,
    cx: &mut Context<AnalysisWindow>,
) -> impl IntoElement {
    let width = if wide { px(800.0) } else { px(720.0) };
    let height = if wide { px(650.0) } else { px(480.0) };
    let mut card = div()
        .id("editor-card")
        .w(width)
        .h(height)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(16.0))
        .rounded_lg()
        .bg(rgb(0x1b1d21))
        .border_1()
        .border_color(rgb(0x3a414b))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
        });
    card = if wide {
        card.child(signal_body(window, cx))
    } else {
        card.child(mapping_body(window, cx))
    };
    if let Some(prompt) = &window.dialogs.prompt {
        let (title, text) = match prompt {
            Prompt::Channel(text) => ("CAN 通道号", text.clone()),
            Prompt::GroupName(text) => ("信号组名称", text.clone()),
        };
        card = card.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0xd5d8dc))
                .child(format!("{title}：{text}▌  回车确认，Esc 取消")),
        );
    }
    card.child(
        div()
            .flex()
            .justify_end()
            .child(button("dialog-close", "关闭", false, cx, |this, cx| {
                this.dialogs.kind = Kind::Closed;
                this.dialogs.prompt = None;
                cx.notify();
            })),
    )
}

fn mapping_body(window: &AnalysisWindow, cx: &mut Context<AnalysisWindow>) -> impl IntoElement {
    let rows = window.session.channel_rows(&window.dialogs.extra);
    let selected = window.dialogs.selected_channel;
    let mut table = div()
        .id("dbc-table")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(2.0));
    for row in rows {
        let channel = row.channel;
        let on = selected == Some(channel);
        let label = if row.in_blf {
            format!("{channel} · BLF")
        } else {
            channel.to_string()
        };
        table = table.child(
            div()
                .id(("dbc-row", channel as usize))
                .px(px(8.0))
                .py(px(6.0))
                .rounded_md()
                .flex()
                .items_center()
                .gap(px(8.0))
                .bg(if on { rgb(0x1d3a42) } else { rgb(0x20242a) })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.dialogs.selected_channel = Some(channel);
                        cx.notify();
                    }),
                )
                .child(div().w(px(110.0)).child(label))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(row.dbc_label.clone())
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(0x8b919a))
                                .child(row.dbc_tip.clone()),
                        ),
                )
                .child(div().w(px(150.0)).child(row.match_text)),
        );
    }
    let recent = window.dialogs.recent.clone();
    let mut recent_row = div().flex().flex_col().gap(px(4.0));
    if recent.is_empty() {
        recent_row = recent_row.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0x8b919a))
                .child("最近 DBC：暂无"),
        );
    } else {
        recent_row = recent_row.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0x8b919a))
                .child("最近 DBC"),
        );
        for (index, path) in recent.into_iter().enumerate() {
            let exists = path.is_file();
            let shown = path.display().to_string();
            recent_row = recent_row.child(
                div()
                    .id(("recent-dbc", index))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded_md()
                    .text_size(px(12.0))
                    .text_color(if exists { rgb(0xd5d8dc) } else { rgb(0x6d737c) })
                    .bg(rgb(0x20242a))
                    .cursor_pointer()
                    .child(shown)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            assign_recent(this, index);
                            cx.notify();
                        }),
                    ),
            );
        }
    }
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(div().text_size(px(15.0)).child("配置 DBC"))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0xb7bdc4))
                .child("为当前分析窗口的 CAN 通道指定 DBC；未配置的通道仍可查看原始报文。"),
        )
        .child(
            div()
                .flex()
                .text_size(px(12.0))
                .text_color(rgb(0x8b919a))
                .child(div().w(px(118.0)).child("通道"))
                .child(div().flex_1().child("DBC"))
                .child(div().w(px(150.0)).child("报文匹配率")),
        )
        .child(div().text_size(px(11.0)).text_color(rgb(0x6d737c)).child(
            "按当前 BLF 中不同报文 ID 统计，区分标准帧和扩展帧；匹配率不能证明信号值解析正确。",
        ))
        .child(table)
        .child(
            div()
                .flex()
                .gap(px(6.0))
                .flex_wrap()
                .child(button("add-channel", "新增通道", false, cx, |this, cx| {
                    let next = this
                        .session
                        .channel_rows(&this.dialogs.extra)
                        .last()
                        .map(|row| row.channel.saturating_add(1))
                        .unwrap_or(0);
                    this.dialogs.prompt = Some(Prompt::Channel(next.to_string()));
                    cx.notify();
                }))
                .child(button("assign-dbc", "指定 DBC", false, cx, |this, cx| {
                    assign_picked_dbc(this);
                    cx.notify();
                }))
                .child(button("delete-mapping", "删除映射", false, cx, |this, cx| {
                    if let Some(channel) = this.dialogs.selected_channel {
                        this.session.remove_channel(channel);
                        this.dialogs.extra.remove(&channel);
                        this.note_result(Ok(()));
                    } else {
                        this.session.note = "请先选择一个通道".into();
                        this.note_result(Ok(()));
                    }
                    cx.notify();
                })),
        )
        .child(recent_row)
}

fn signal_body(window: &AnalysisWindow, cx: &mut Context<AnalysisWindow>) -> impl IntoElement {
    let query = window.dialogs.query.to_lowercase();
    let mut entries: Vec<(SignalKey, bool, bool)> = window
        .session
        .available
        .iter()
        .map(|key| {
            let checked = window
                .session
                .signal_refs
                .iter()
                .any(|item| &item.key == key);
            (key.clone(), checked, false)
        })
        .collect();
    for reference in &window.session.signal_refs {
        if window
            .session
            .available
            .iter()
            .any(|key| key == &reference.key)
        {
            continue;
        }
        entries.push((reference.key.clone(), true, true));
    }
    let total_available = window.session.available.len();
    let chosen = entries.iter().filter(|(_, checked, _)| *checked).count();
    let names: Vec<String> = entries
        .iter()
        .filter(|(_, checked, _)| *checked)
        .map(|(key, _, _)| key.name.clone())
        .collect();
    let filtered: Vec<_> = entries
        .into_iter()
        .filter(|(key, _, unresolved)| {
            if query.is_empty() {
                return true;
            }
            let label = if *unresolved {
                format!("[未解析] {}", key.label())
            } else {
                key.label()
            };
            label.to_lowercase().contains(&query)
        })
        .take(300)
        .collect();
    let summary = if names.is_empty() {
        "当前未选择信号".to_string()
    } else {
        let mut preview = names
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        if names.len() > 3 {
            preview.push_str(&format!("  等 {} 个信号", names.len()));
        }
        format!("当前已选  {preview}")
    };
    let group_name = window
        .dialogs
        .current_group()
        .map(|group| group.name.clone())
        .unwrap_or_else(|| "暂无信号组".into());
    let placeholder = if window.dialogs.query.is_empty() {
        "搜索信号 / 报文 ID"
    } else {
        ""
    };
    let mut list = div()
        .id("signal-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(2.0));
    for (index, (key, checked, unresolved)) in filtered.into_iter().enumerate() {
        let mark = if checked { "☑" } else { "☐" };
        let label = if unresolved {
            format!("{mark} [未解析] {}", key.label())
        } else {
            format!("{mark} {}", key.label())
        };
        let toggle = key.clone();
        list = list.child(
            div()
                .id(("sig", index))
                .px(px(8.0))
                .py(px(4.0))
                .rounded_md()
                .text_size(px(12.0))
                .bg(if checked {
                    rgb(0x1d3a42)
                } else {
                    rgb(0x20242a)
                })
                .cursor_pointer()
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        let checked = this
                            .session
                            .signal_refs
                            .iter()
                            .any(|item| item.key == toggle);
                        this.session.set_signal_checked(&toggle, !checked);
                        this.note_result(Ok(()));
                        cx.notify();
                    }),
                ),
        );
    }
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(div().text_size(px(15.0)).child("添加信号"))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0xb7bdc4))
                .child("勾选自动生效；新增信号会在后台加载并优先显示当前区域。"),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .rounded_md()
                .bg(rgb(0x141518))
                .border_1()
                .border_color(rgb(0x3a414b))
                .text_color(if window.dialogs.query.is_empty() {
                    rgb(0x6d737c)
                } else {
                    rgb(0xd5d8dc)
                })
                .child(if window.dialogs.query.is_empty() {
                    placeholder.to_string()
                } else {
                    format!("{}▌", window.dialogs.query)
                }),
        )
        .child(
            div()
                .text_size(px(12.0))
                .child(format!("可用信号 {total_available}  ·  {chosen} 个已选")),
        )
        .child(list)
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0xb7bdc4))
                .child(summary),
        )
        .child(
            div()
                .flex()
                .gap(px(6.0))
                .items_center()
                .child(
                    div()
                        .id("signal-group-cycle")
                        .flex_1()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded_md()
                        .bg(rgb(0x262a30))
                        .cursor_pointer()
                        .child(group_name)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                if !this.dialogs.groups.is_empty() {
                                    this.dialogs.group_index =
                                        (this.dialogs.group_index + 1) % this.dialogs.groups.len();
                                }
                                cx.notify();
                            }),
                        ),
                )
                .child(button("replace-group", "替换", false, cx, |this, cx| {
                    apply_current_group(this, false);
                    cx.notify();
                }))
                .child(button("append-group", "追加", false, cx, |this, cx| {
                    apply_current_group(this, true);
                    cx.notify();
                })),
        )
        .child(
            div()
                .flex()
                .gap(px(6.0))
                .flex_wrap()
                .child(button("save-group", "保存为信号组", false, cx, |this, cx| {
                    if this.session.signal_refs.is_empty() {
                        this.session.note = "请先选择至少一个信号".into();
                        this.note_result(Ok(()));
                    } else {
                        let suggested = this
                            .dialogs
                            .current_group()
                            .map(|group| group.name.clone())
                            .unwrap_or_default();
                        this.dialogs.prompt = Some(Prompt::GroupName(suggested));
                    }
                    cx.notify();
                }))
                .child(button("delete-group", "删除组", false, cx, |this, cx| {
                    delete_current_group(this);
                    cx.notify();
                }))
                .child(button("import-group-file", "导入组", false, cx, |this, cx| {
                    import_group_file(this);
                    cx.notify();
                }))
                .child(button("export-group-file", "导出组", false, cx, |this, cx| {
                    export_group_file(this);
                    cx.notify();
                })),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(0xc4a574))
                .child(window.dialogs.notice.clone()),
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

fn delete_current_group(window: &mut AnalysisWindow) {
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
    window.note_result(Ok(()));
}

fn import_group_file(window: &mut AnalysisWindow) {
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

fn typed_char(event: &KeyDownEvent) -> Option<char> {
    if let Some(text) = event.keystroke.key_char.as_deref() {
        let mut chars = text.chars();
        let ch = chars.next()?;
        if chars.next().is_none() && !ch.is_control() {
            return Some(ch);
        }
    }
    let key = event.keystroke.key.to_ascii_lowercase();
    let mut chars = key.chars();
    let ch = chars.next()?;
    if chars.next().is_none() && !ch.is_control() {
        Some(ch)
    } else {
        None
    }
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
