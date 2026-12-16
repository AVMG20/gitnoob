//! Git activity: every git command the app ran on the user's behalf (queries are left out by
//! the core), newest last, and a box to run your own git command in the active repository.
//! Shown as a bottom panel; the status bar shows the last command. OWNER: shell agent.
use crate::assets::Lucide;
use crate::shell_widgets::icon_button;
use crate::state;
use crate::theme::{u, ui};
use gitnoob_core::git_cmd::{self, GitCommand};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};

const KEEP: usize = 500;

#[derive(Clone)]
struct Entry {
    line: SharedString,
    ok: bool,
    at: i64,
    /// Output, for commands typed here.
    output: Option<SharedString>,
    typed: bool,
}

pub struct ActivityLog {
    entries: Vec<Entry>,
    input: Entity<InputState>,
    scroll: ScrollHandle,
    history_ix: Option<usize>,
    running: bool,
    _task: Task<()>,
    _sub: Subscription,
}

impl ActivityLog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded::<GitCommand>();
        git_cmd::report_to(move |c| {
            let _ = tx.try_send(c);
        });
        let task = cx.spawn(async move |this, cx| {
            while let Ok(c) = rx.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.push(Entry { line: c.line.into(), ok: c.ok, at: now(), output: None, typed: false });
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Run a git command here, e.g. log --oneline -5"));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let line = input.read(cx).value().trim().to_string();
                if !line.is_empty() {
                    input.update(cx, |i, cx| i.set_value("", window, cx));
                    this.run(line, cx);
                }
            }
        });
        ActivityLog { entries: Vec::new(), input, scroll: ScrollHandle::new(), history_ix: None, running: false, _task: task, _sub: sub }
    }

    fn push(&mut self, e: Entry) {
        self.entries.push(e);
        if self.entries.len() > KEEP {
            self.entries.remove(0);
        }
        self.scroll.scroll_to_bottom();
    }

    /// The last command, for the status bar.
    pub fn last_line(&self) -> Option<SharedString> {
        self.entries.last().map(|e| e.line.clone())
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.focus(window, cx));
    }

    fn run(&mut self, line: String, cx: &mut Context<Self>) {
        let Some(project) = crate::app::active_project(cx) else {
            crate::shell_toasts::info(cx, "Open a repository first");
            return;
        };
        let text = line.trim_start_matches("git ").trim().to_string();
        let args = split_args(&text);
        if args.is_empty() {
            return;
        }
        crate::shell_store::update(cx, |s| {
            s.typed_commands.retain(|c| *c != text);
            s.typed_commands.push(text.clone());
            if s.typed_commands.len() > 100 {
                s.typed_commands.remove(0);
            }
        });
        self.history_ix = None;
        self.running = true;
        cx.notify();
        let task = project.read(cx).call(cx, move |s| gitnoob_core::commands::run_git(s, args));
        let shown = format!("git {text}");
        // The repository it ran in, even when another tab is in front by the time it is done.
        let ran_in = project.downgrade();
        cx.spawn(async move |this, cx| {
            let res = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                let (ok, out) = match res {
                    Ok(o) => (o.ok, format!("{}{}", o.stdout, if o.stderr.trim().is_empty() { String::new() } else { format!("\n{}", o.stderr) })),
                    Err(e) => (false, e),
                };
                let out = out.trim_end().to_string();
                let out: String = if out.len() > 60_000 { format!("{}\n… (cut)", &out[..out.floor_char_boundary(60_000)]) } else { out };
                this.push(Entry { line: shown.into(), ok, at: now(), output: Some(out.into()), typed: true });
                cx.notify();
            })
            .ok();
            ran_in.update(cx, |p, cx| p.refresh(crate::project::Refresh::ALL, cx)).ok();
        })
        .detach();
    }

    fn recall(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let list = crate::shell_store::get(cx).typed_commands.clone();
        if list.is_empty() {
            return;
        }
        let ix = match self.history_ix {
            None if delta < 0 => list.len() - 1,
            None => return,
            Some(i) => (i as isize + delta).clamp(0, list.len() as isize - 1) as usize,
        };
        self.history_ix = Some(ix);
        let v = list[ix].clone();
        self.input.update(cx, |i, cx| i.set_value(v, window, cx));
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Splits like a shell would for simple cases: spaces, '…' and "…" quotes, backslash escapes.
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                has = true;
            }
            (Some(q), c) if c == q => quote = None,
            (None, '\\') | (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (_, c) => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// The log's height: 260px, or under a third of a short window.
pub fn height(window: &Window) -> Pixels {
    let rem = f32::from(window.rem_size()) / crate::theme::BASE_FONT;
    px((f32::from(window.viewport_size().height) * 0.3).clamp(150., 260. * rem))
}

impl Render for ActivityLog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = ui(cx);
        let mono = cx.theme().mono_font_family.clone();
        let code = state::config(cx).global.editor_font_size as f32;
        let rows: Vec<AnyElement> = self
            .entries
            .iter()
            .enumerate()
            .map(|(ix, e)| {
                let line = e.line.clone();
                v_flex()
                    .id(("log", ix))
                    .px(u(12.))
                    .py(u(3.))
                    .gap(u(2.))
                    .hover(|s| s.bg(c.hover))
                    .child(
                        h_flex()
                            .gap(u(8.))
                            .child(Icon::new(Lucide(if e.ok { "check" } else { "x" })).size(u(12.)).text_color(if e.ok { c.success } else { c.danger }))
                            .child(div().w(u(64.)).flex_none().text_size(u(11.5)).text_color(c.placeholder).child(crate::shell_widgets::ago(e.at)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_size(px(code))
                                    .text_color(if e.typed { c.match_fg } else { c.text })
                                    .child(e.line.clone()),
                            ),
                    )
                    .when_some(e.output.clone(), |el, out| {
                        el.when(!out.is_empty(), |el| {
                            el.child(
                                div()
                                    .ml(u(84.))
                                    .font_family(mono.clone())
                                    .text_size(px(code))
                                    .text_color(c.muted)
                                    .whitespace_normal()
                                    .child(out),
                            )
                        })
                    })
                    .on_click(move |ev, _, cx| {
                        if ev.click_count() == 2 {
                            crate::shell_dialogs::copy(cx, line.to_string(), "Command");
                        }
                    })
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        v_flex()
            .h(height(window))
            .flex_none()
            .w_full()
            .bg(c.sidebar)
            .border_t_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .h(u(34.))
                    .flex_none()
                    .px(u(12.))
                    .gap(u(8.))
                    .border_b_1()
                    .border_color(c.border)
                    .child(Icon::new(Lucide("square-terminal")).size(u(14.)).text_color(c.muted))
                    .child(div().text_size(u(13.)).font_weight(FontWeight::MEDIUM).child("Git activity"))
                    .child(div().text_size(u(12.5)).text_color(c.placeholder).child("Every git command the app runs for you. Double-click to copy."))
                    .child(div().flex_1())
                    .child(icon_button("log-clear", Icon::new(Lucide("trash-2"))).tooltip("Clear").on_click(cx.listener(|this, _, _, cx| {
                        this.entries.clear();
                        cx.notify();
                    })))
                    .child(icon_button("log-close", Icon::new(Lucide("x"))).tooltip("Close").on_click(|_, w, cx| {
                        w.dispatch_action(Box::new(crate::actions::ToggleActivityLog), cx)
                    })),
            )
            .child(
                div()
                    .id("log-list")
                    .flex_1()
                    .min_h_0()
                    .py(u(4.))
                    .relative()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .when(empty, |el| el.child(div().px(u(12.)).py(u(8.)).text_size(u(13.)).text_color(c.placeholder).child("Nothing yet. Fetch, commit or check out and the commands show up here.")))
                    .vertical_scrollbar(&self.scroll),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(u(40.))
                    .px(u(10.))
                    .gap(u(8.))
                    .border_t_1()
                    .border_color(c.border)
                    .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                        this.recall(-1, window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                        this.recall(1, window, cx);
                        cx.stop_propagation();
                    }))
                    .child(div().font_family(mono.clone()).text_size(u(13.)).text_color(c.muted).child("git"))
                    .child(div().flex_1().child(Input::new(&self.input).small().appearance(false).font_family(mono)))
                    .when(self.running, |el| el.child(div().text_size(u(12.)).text_color(c.placeholder).child("running…"))),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits() {
        assert_eq!(super::split_args(r#"log --format="%h %s" -n 3"#), vec!["log", "--format=%h %s", "-n", "3"]);
        assert_eq!(super::split_args("commit -m 'a b'"), vec!["commit", "-m", "a b"]);
    }
}
