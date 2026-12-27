//! One OS window that stacks independent analysis panes.
//!
//! “新增窗口” inserts another pane under the title bar and toolbar. Each pane
//! keeps its own BLF, DBC, signals, cursor and playback.

use canflow_core::session::{KeepOneWindow, WindowId, Workspace};
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    separator::Separator,
    status_bar::StatusBar,
    toolbar::Toolbar,
    ActiveTheme as _, Disableable as _, Selectable as _, TitleBar, WindowExt as _,
};
use gpui_kit::{
    div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Render, Styled,
    Subscription, Window, WindowBounds, WindowOptions,
};

use crate::chrome;
use crate::launch::Launch;
use crate::view::AnalysisWindow;

pub fn run(launch: Launch) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            chrome::apply_startup_theme(cx);
            let options = window_options(cx);
            let open = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| MainWindow::new(window, cx, launch))
            });
            cx.spawn(async move |_cx| {
                if let Err(error) = open.await {
                    eprintln!("打开主窗口失败：{error}");
                }
            })
            .detach();
            cx.activate(true);
        });
}

fn window_options(cx: &mut App) -> WindowOptions {
    WindowOptions {
        focus: true,
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1280.0), px(860.0)),
            cx,
        ))),
        ..TitleBar::window_options()
    }
}

struct MainWindow {
    focus: FocusHandle,
    session: Workspace,
    panes: Vec<Entity<AnalysisWindow>>,
    stack_generation: usize,
    focused_once: bool,
    _observers: Vec<Subscription>,
}

impl MainWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>, launch: Launch) -> Self {
        let session = Workspace::product_default();
        let mut panes = Vec::new();
        let mut observers = Vec::new();
        for (index, id) in session.windows().iter().copied().enumerate() {
            let pane_launch = if index == 0 {
                launch.clone()
            } else {
                Launch::default()
            };
            let pane = Self::create_pane(window, cx, pane_launch, id);
            observers.push(cx.observe(&pane, |_, _, cx| cx.notify()));
            panes.push(pane);
        }
        let mut view = Self {
            focus: cx.focus_handle(),
            session,
            panes,
            stack_generation: 0,
            focused_once: false,
            _observers: observers,
        };
        view.sync_active(cx);
        view
    }

    fn create_pane(
        window: &mut Window,
        cx: &mut Context<Self>,
        launch: Launch,
        id: WindowId,
    ) -> Entity<AnalysisWindow> {
        cx.new(|cx| AnalysisWindow::new(window, cx, launch, id))
    }

    fn active_pane(&self) -> Entity<AnalysisWindow> {
        self.panes[self.session.active_index()].clone()
    }

    fn sync_active(&mut self, cx: &mut Context<Self>) {
        let active = self.session.active_index();
        for (index, pane) in self.panes.iter().enumerate() {
            pane.update(cx, |pane, cx| {
                pane.set_active(index == active);
                cx.notify();
            });
        }
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.panes.len() || index == self.session.active_index() {
            return;
        }
        self.session.select(index);
        self.sync_active(cx);
        cx.notify();
    }

    fn open_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.session.open();
        let pane = Self::create_pane(window, cx, Launch::default(), id);
        self._observers
            .push(cx.observe(&pane, |_, _, cx| cx.notify()));
        self.panes.push(pane);
        self.stack_generation = self.stack_generation.wrapping_add(1);
        self.sync_active(cx);
        let count = self.session.len();
        self.active_pane().update(cx, |pane, cx| {
            pane.set_status(format!("已打开新的分析窗口，当前 {count} 个。"));
            cx.notify();
        });
        cx.notify();
    }

    fn close_active(&mut self, cx: &mut Context<Self>) {
        let closing = self.session.active_index();
        match self.session.close_active() {
            Err(KeepOneWindow) => {
                self.active_pane().update(cx, |pane, cx| {
                    pane.set_status("至少保留一个分析窗口");
                    cx.notify();
                });
            }
            Ok(_) => {
                if closing < self.panes.len() {
                    self.panes.remove(closing);
                }
                if closing < self._observers.len() {
                    drop(self._observers.remove(closing));
                }
                self.stack_generation = self.stack_generation.wrapping_add(1);
                self.sync_active(cx);
                let count = self.session.len();
                self.active_pane().update(cx, |pane, cx| {
                    pane.set_status(format!("已关闭一个分析窗口，当前 {count} 个。"));
                    cx.notify();
                });
            }
        }
        cx.notify();
    }

    fn cycle_pane(&mut self, cx: &mut Context<Self>) {
        if self.session.len() < 2 {
            self.active_pane().update(cx, |pane, cx| {
                pane.set_status("只有一个分析窗口");
                cx.notify();
            });
            cx.notify();
            return;
        }
        self.session.cycle();
        self.sync_active(cx);
        let index = self.session.active_index();
        let count = self.session.len();
        self.active_pane().update(cx, |pane, cx| {
            pane.set_status(format!(
                "切换到下一个分析窗口（{} / {}）",
                index + 1,
                count
            ));
            cx.notify();
        });
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        let key = key.as_str();
        let modifiers = event.keystroke.modifiers;
        let ctrl = modifiers.control || modifiers.platform;
        if ctrl && modifiers.shift && key == "n" {
            self.open_pane(window, cx);
            cx.stop_propagation();
        } else if ctrl && !modifiers.shift && key == "w" {
            self.close_active(cx);
            cx.stop_propagation();
        } else if ctrl && key == "tab" {
            self.cycle_pane(cx);
            cx.stop_propagation();
        } else {
            let pane = self.active_pane();
            pane.update(cx, |pane, cx| pane.on_key(event, window, cx));
        }
    }

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane();
        let windows = self.session.len();
        let can_close = windows > 1;
        TitleBar::new().child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .w_full()
                .child(div().text_size(px(13.0)).child("CANFlow Rust"))
                .child(
                    div().occlude().child(
                        Button::new("new-window")
                            .ghost()
                            .label("新增窗口")
                            .tooltip("Ctrl+Shift+N")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_pane(window, cx);
                            })),
                    ),
                )
                .child(
                    div().occlude().child(
                        Button::new("close-window")
                            .ghost()
                            .label("关闭窗口")
                            .tooltip("Ctrl+W")
                            .disabled(!can_close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_active(cx);
                            })),
                    ),
                )
                .child(Separator::vertical().h(px(16.0)))
                .child(
                    div().occlude().child(
                        Button::new("project-menu")
                            .ghost()
                            .label("项目")
                            .dropdown_caret(true)
                            .dropdown_menu({
                                let pane = pane.clone();
                                move |menu, _, _| {
                                    menu.accessibility_label("项目")
                                        .item(PopupMenuItem::new("打开").on_click({
                                            let pane = pane.clone();
                                            move |_, _, cx| {
                                                let _ = pane.update(cx, |this, cx| {
                                                    this.pick_project();
                                                    cx.notify();
                                                });
                                            }
                                        }))
                                        .item(PopupMenuItem::new("另存为").on_click({
                                            let pane = pane.clone();
                                            move |_, _, cx| {
                                                let _ = pane.update(cx, |this, cx| {
                                                    this.save_project_as();
                                                    cx.notify();
                                                });
                                            }
                                        }))
                                }
                            }),
                    ),
                )
                .child(
                    div().occlude().child(
                        Button::new("save-project")
                            .ghost()
                            .label("保存项目")
                            .tooltip("保存当前窗口的 DBC 映射和信号选择")
                            .on_click({
                                let pane = pane.clone();
                                move |_, _, cx| {
                                    let _ = pane.update(cx, |this, cx| {
                                        this.save_project();
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{windows} 个分析窗口")),
                ),
        )
    }

    fn command_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane();
        let snapshot = pane.read(cx);
        let playing = snapshot.is_playing();
        let paused = snapshot.is_paused();
        let stopped = snapshot.is_stopped();
        let can_play = !playing;
        let can_pause = playing;
        let can_stop = playing || paused || snapshot.decoding();
        let show_files = snapshot.show_files;
        let show_display = snapshot.show_display;
        let show_raw = snapshot.show_raw;
        let has_capture = snapshot.has_capture();
        Toolbar::new("analysis-toolbar")
            .w_full()
            .px(px(8.0))
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                Button::new("import-blf")
                    .label("导入 BLF")
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.pick_blf();
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("file-manager")
                    .label("文件管理")
                    .selected(show_files)
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.toggle_files();
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("config-dbc")
                    .label("配置 DBC")
                    .tooltip("为当前分析窗口的 CAN 通道指定 DBC")
                    .on_click({
                        let pane = pane.clone();
                        move |_, window, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.open_mapping(window, cx);
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("add-signal")
                    .label("添加信号")
                    .tooltip("勾选后立即显示。可按信号名或报文 ID 搜索。")
                    .on_click({
                        let pane = pane.clone();
                        move |_, window, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.open_signals(window, cx);
                                cx.notify();
                            });
                        }
                    }),
            )
            .content(Separator::vertical().h(px(16.0)))
            .child(
                Button::new("start-replay")
                    .label("开始回放")
                    .disabled(!can_play)
                    .tooltip(if can_play {
                        "从当前时刻开始回放"
                    } else {
                        "正在回放"
                    })
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.start_replay();
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("pause-replay")
                    .label("暂停")
                    .disabled(!can_pause)
                    .tooltip(if can_pause {
                        "暂停回放"
                    } else {
                        "当前未在回放"
                    })
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.pause_replay();
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("stop-replay")
                    .label("停止")
                    .disabled(!can_stop && stopped)
                    .tooltip("停止当前窗口的解码或回放")
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.stop_replay();
                                cx.notify();
                            });
                        }
                    }),
            )
            .content(Separator::vertical().h(px(16.0)))
            .child(
                Button::new("display-settings")
                    .label("显示设置")
                    .selected(show_display)
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.toggle_display();
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                Button::new("raw-frames")
                    .label("原始报文")
                    .selected(show_raw)
                    .disabled(!has_capture)
                    .tooltip(if has_capture {
                        "查看最近 1000 条报文"
                    } else {
                        "请先导入 BLF"
                    })
                    .on_click({
                        let pane = pane.clone();
                        move |_, _, cx| {
                            let _ = pane.update(cx, |this, cx| {
                                this.toggle_raw(cx);
                                cx.notify();
                            });
                        }
                    }),
            )
    }

    fn status_bar(&self, cx: &App) -> impl IntoElement {
        let pane = self.active_pane();
        let snapshot = pane.read(cx);
        StatusBar::new()
            .left(snapshot.current_step())
            .child(snapshot.cursor_reading(snapshot.playhead_reading()))
            .right(snapshot.decode_progress())
    }

    fn pane_stack(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut stack = v_resizable(("analysis-stack", self.stack_generation));
        for (index, pane) in self.panes.iter().enumerate() {
            stack = stack.child(
                resizable_panel()
                    .size_range(px(180.0)..px(f32::MAX))
                    .child(
                        div()
                            .id(("pane-slot", pane.read(cx).id()))
                            .size_full()
                            .p(px(4.0))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                    this.activate(index, cx);
                                }),
                            )
                            .child(pane.clone()),
                    ),
            );
        }
        stack
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus, cx);
        }
        let importing = self.panes.iter().any(|pane| pane.read(cx).importing());
        if importing {
            window.request_animation_frame();
        }
        let status = {
            let pane = self.active_pane();
            pane.read(cx).status_line().to_string()
        };
        div()
            .id("workspace")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(13.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key(event, window, cx)
            }))
            .child(self.title_bar(cx))
            .child(self.command_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(4.0))
                    .child(div().size_full().child(self.pane_stack(cx))),
            )
            .child(
                div()
                    .px(px(12.0))
                    .py(px(2.0))
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(status),
            )
            .child(self.status_bar(cx))
    }
}
