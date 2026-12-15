mod desktop;
mod manage;
use remote_commander::store::{self, Decision};
mod tray;
mod zoom;

use iced::widget::{
    button, column, container, radio, row, scrollable, space, stack, svg, text, text_input,
};
use iced::{
    Alignment::Center, Color, Element, Font, Length::Fill, Size, Subscription, Task, window,
};
use iced_themer::{ThemeConfig, Themed};
use manage::{Action, Snapshot};
use std::{sync::Arc, time::Duration};

fn main() -> iced::Result {
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        // SAFETY: single threaded before the GUI runtime starts.
        unsafe { std::env::set_var("WGPU_POWER_PREF", "low") }
    }
    desktop::integrate();
    let config = Arc::new(
        include_str!("../theme.toml")
            .parse::<ThemeConfig>()
            .expect("embedded theme"),
    );
    let font = config.font();
    let theme = config.clone();
    let app = iced::daemon(move || boot(config.clone()), update, view)
        .title("Remote Commander")
        .theme(move |_: &State, _| theme.theme())
        .scale_factor(|state: &State, _| state.zoom.scale_factor())
        .subscription(subscription);
    if let Some(font) = font {
        app.default_font(font).run()
    } else {
        app.run()
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Activity,
    Permissions,
    Setup,
}
#[derive(Default)]
struct Requests {
    busy: bool,
    polling: bool,
    discard_poll: bool,
}

impl Requests {
    fn begin(&mut self, poll: bool) -> bool {
        if self.busy || (poll && self.polling) {
            return false;
        }
        if poll {
            self.polling = true;
        } else {
            self.busy = true;
            // A click takes priority over an older snapshot, even if it arrives later.
            self.discard_poll = self.polling;
        }
        true
    }

    fn finish(&mut self, poll: bool) -> bool {
        if poll {
            self.polling = false;
            !std::mem::take(&mut self.discard_poll)
        } else {
            self.busy = false;
            true
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Ask,
    Allow,
    Deny,
}

struct State {
    theme: Arc<ThemeConfig>,
    pattern: svg::Handle,
    window: Option<window::Id>,
    focused: bool,
    window_size: Size,
    tray: bool,
    zoom: zoom::Zoom,
    page: Page,
    snapshot: Option<Snapshot>,
    requests: Requests,
    last_pending: i64,
    review: Option<i64>,
    notice: String,
    error: bool,
    command: String,
    project: String,
    mode: Mode,
    filter: String,
}
#[derive(Debug, Clone)]
enum Msg {
    Zoom(zoom::Action),
    Tray(tray::Event),
    Close(window::Id),
    Focus(window::Id, bool),
    Resize(window::Id, Size),
    Page(Page),
    Review(Option<i64>),
    Run(Action),
    CheckQueue,
    Pending(i64),
    Done {
        poll: bool,
        result: Result<Snapshot, String>,
    },
    Command(String),
    Project(String),
    Mode(Mode),
    Filter(String),
    Search(String),
}
fn boot(theme: Arc<ThemeConfig>) -> (State, Task<Msg>) {
    let mut s = State {
        theme,
        pattern: svg::Handle::from_memory(include_bytes!("../packaging/fractal.svg").as_slice()),
        window: None,
        focused: false,
        window_size: Size::new(970., 730.),
        tray: false,
        zoom: Default::default(),
        page: Page::Activity,
        snapshot: None,
        requests: Requests::default(),
        last_pending: 0,
        review: None,
        notice: String::new(),
        error: false,
        command: String::new(),
        project: String::new(),
        mode: Mode::Ask,
        filter: String::new(),
    };
    let open = open_window(&mut s);
    (s, open)
}
fn open_window(s: &mut State) -> Task<Msg> {
    if let Some(id) = s.window {
        return window::minimize(id, false).chain(window::gain_focus(id));
    }
    let open = create_window(s);
    Task::batch([open, update(s, Msg::Run(Action::Poll))])
}

fn create_window(s: &mut State) -> Task<Msg> {
    let (id, open) = window::open(window::Settings {
        size: s.window_size,
        min_size: Some(Size::new(760., 510.)),
        icon: window::icon::from_rgba(include_bytes!("../packaging/icon.rgba").to_vec(), 256, 256)
            .ok(),
        exit_on_close_request: false,
        platform_specific: window::settings::PlatformSpecific {
            application_id: "remote-commander".into(),
            ..Default::default()
        },
        ..Default::default()
    });
    s.window = Some(id);
    s.focused = false;
    open.discard()
}

// Each request can surface the window once, even if the user hides it again.
fn show_pending(s: &mut State, newest: i64) -> Task<Msg> {
    if newest <= s.last_pending {
        return Task::none();
    }
    s.last_pending = newest;
    if s.focused {
        return Task::none();
    }
    s.page = Page::Activity;
    let Some(id) = s.window else {
        return open_window(s);
    };
    if !s.snapshot.as_ref().is_some_and(|data| {
        data.history
            .iter()
            .any(|e| Some(e.id) == s.review && e.status == "Pending")
    }) {
        s.review = None;
    }
    // Wayland ignores both unminimize and focus_window. Map a new surface
    // before retiring the old one, keeping the form and review in State.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return create_window(s).chain(window::close(id));
    }
    let raise = open_window(s).chain(window::request_user_attention(
        id,
        Some(window::UserAttention::Informational),
    ));
    if s.review.is_some() {
        return raise;
    }
    raise.chain(iced::widget::operation::snap_to(
        "page",
        iced::widget::operation::RelativeOffset::START,
    ))
}
fn subscription(s: &State) -> Subscription<Msg> {
    Subscription::batch([
        Subscription::run(tray::events).map(Msg::Tray),
        window::close_requests().map(Msg::Close),
        if s.window.is_some() {
            iced::time::every(Duration::from_secs(2)).map(|_| Msg::Run(Action::Poll))
        } else {
            iced::time::every(Duration::from_secs(2)).map(|_| Msg::CheckQueue)
        },
        iced::event::listen_with(|e, _, id| match e {
            iced::Event::Window(window::Event::Focused) => Some(Msg::Focus(id, true)),
            iced::Event::Window(window::Event::Unfocused) => Some(Msg::Focus(id, false)),
            iced::Event::Window(window::Event::Resized(size)) => Some(Msg::Resize(id, size)),
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                zoom::shortcut(&key, modifiers).map(Msg::Zoom)
            }
            _ => None,
        }),
    ])
}
fn update(s: &mut State, msg: Msg) -> Task<Msg> {
    match msg {
        Msg::Focus(id, focused) => {
            if s.window == Some(id) {
                s.focused = focused;
            }
        }
        Msg::Resize(id, size) => {
            if s.window == Some(id) && size.width > 0. && size.height > 0. {
                s.window_size = size;
            }
        }
        Msg::Close(id) => {
            if s.window != Some(id) {
                return Task::none();
            }
            s.focused = false;
            if !s.tray {
                return iced::exit();
            }
            s.review = None;
            s.window = None;
            return window::close(id);
        }
        Msg::Tray(tray::Event::Availability(on)) => {
            s.tray = on;
            if !on && s.window.is_none() {
                return open_window(s);
            }
        }
        Msg::Tray(tray::Event::Open) => return open_window(s),
        Msg::Tray(tray::Event::Quit) => return iced::exit(),
        Msg::Zoom(z) => s.zoom.apply(z),
        Msg::Review(id) => s.review = id,
        Msg::Page(p) => {
            s.review = None;
            s.page = p;
            s.notice.clear();
        }
        Msg::Command(v) => s.command = v,
        Msg::Project(v) => s.project = v,
        Msg::Mode(v) => s.mode = v,
        Msg::Filter(v) => {
            s.filter.clone_from(&v);
            return Task::perform(
                async move {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    v
                },
                Msg::Search,
            );
        }
        Msg::Search(query) => {
            if s.filter == query && s.snapshot.as_ref().is_none_or(|snap| snap.filter != query) {
                return update(s, Msg::Run(Action::Poll));
            }
        }
        Msg::CheckQueue => {
            return Task::perform(
                async {
                    tokio::task::spawn_blocking(store::latest_pending)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default()
                },
                Msg::Pending,
            );
        }
        Msg::Pending(id) => {
            if s.window.is_none() {
                return show_pending(s, id);
            }
        }
        Msg::Run(action) => {
            let poll = matches!(action, Action::Poll);
            if !s.requests.begin(poll) {
                return Task::none();
            }
            if matches!(action, Action::Decide(..)) {
                s.review = None;
            }
            let filter = s.filter.clone();
            return Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || manage::perform(action, filter))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| format!("{e:#}"))
                },
                move |result| Msg::Done { poll, result },
            );
        }
        Msg::Done { poll, result } => {
            if !s.requests.finish(poll) {
                return Task::none();
            }
            let mut snap = match result {
                Ok(snap) => snap,
                Err(e) => {
                    s.error = true;
                    s.notice = e;
                    return Task::none();
                }
            };
            if s.snapshot.is_none() && !snap.installed && !matches!(snap.active, Ok(true)) {
                s.page = Page::Setup
            }
            if let Some(note) = snap.notice.take() {
                s.notice = note;
                s.error = false;
            }
            let newest = snap
                .history
                .iter()
                .filter(|e| e.status == "Pending")
                .map(|e| e.id)
                .max()
                .unwrap_or_default();
            let outdated = snap.filter != s.filter;
            s.snapshot = Some(snap);
            if s.window.is_some() {
                let show = show_pending(s, newest);
                if outdated {
                    return Task::batch([show, update(s, Msg::Run(Action::Poll))]);
                }
                return show;
            }
        }
    }
    Task::none()
}
fn input_style(theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    let mut style = text_input::default(theme, status);
    style.placeholder = Color {
        a: 0.75,
        ..theme.palette().text
    };
    style.border.radius = 6.into();
    style
}

fn selected_tab(theme: &iced::Theme, status: button::Status) -> button::Style {
    let mut style = button::primary(theme, status);
    if status == button::Status::Active {
        style.background = Some(theme.palette().danger.into());
        style.text_color = theme.palette().background;
    }
    style.border.radius = 6.into();
    style
}

fn action(label: &str, enabled: bool, op: Action) -> Element<'_, Msg> {
    button(text(label).size(15))
        .padding([9, 16])
        .on_press_maybe(enabled.then_some(Msg::Run(op)))
        .into()
}
// Bound the text sent to the list renderer, leaving the full label for search and review.
fn command_preview(label: &str) -> String {
    let mut chars = label.chars();
    let mut preview: String = chars
        .by_ref()
        .take(100)
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn view(s: &State, _: window::Id) -> Element<'_, Msg> {
    let p = s.theme.theme().palette();
    let muted = Color { a: 0.82, ..p.text };
    let snap = s.snapshot.as_ref();
    let installed = snap.is_some_and(|v| v.installed);
    let active = snap.is_some_and(|v| matches!(v.active, Ok(true)));
    let status_error = snap.and_then(|v| v.active.as_ref().err());
    let status = match (snap, installed, active) {
        (None, _, _) => "Checking…",
        _ if status_error.is_some() => "Status unavailable",
        (_, false, false) => "Not installed",
        (_, _, true) => "Listening",
        _ => "Stopped",
    };
    let pending = snap.map_or(0, |v| {
        v.history.iter().filter(|e| e.status == "Pending").count()
    });
    let control = if installed || active {
        if active {
            action("Stop server", !s.requests.busy, Action::Stop)
        } else {
            action(
                "Start server",
                !s.requests.busy && status_error.is_none(),
                Action::Start,
            )
        }
    } else {
        button("Set up server")
            .on_press(Msg::Page(Page::Setup))
            .padding([9, 16])
            .into()
    };
    let header = row![
        column![
            text("Remote Commander").size(29).font(Font {
                weight: iced::font::Weight::Bold,
                ..Font::DEFAULT
            }),
            text("Local command broker").size(15).color(muted)
        ]
        .spacing(3),
        space::horizontal(),
        text(status).color(if active { p.success } else { p.warning }),
        control
    ]
    .align_y(Center)
    .spacing(20);
    let mut tabs = row![].spacing(8);
    for (page, name) in [
        (
            Page::Activity,
            if pending > 0 {
                format!("Activity  ({pending})")
            } else {
                "Activity".into()
            },
        ),
        (Page::Permissions, "Permissions".into()),
        (Page::Setup, "Setup".into()),
    ] {
        tabs = tabs.push(
            button(text(name))
                .padding([9, 18])
                .style(if page == s.page {
                    selected_tab
                } else {
                    button::text
                })
                .on_press(Msg::Page(page)),
        );
    }
    let mut root = column![header, tabs].spacing(20);
    if let Some(error) = status_error {
        root = root.push(text(error).size(15).color(p.danger));
    }
    if !s.notice.is_empty() {
        root = root.push(
            text(&s.notice)
                .color(if s.error { p.danger } else { p.success })
                .size(15),
        )
    }
    let mut content = column![].spacing(16);
    match s.page {
        Page::Setup => {
            let label = if installed {
                "Update server and client"
            } else {
                "Install server and client"
            };
            content = content
                .push(text("Server & client").size(22))
                .push(text(concat!("Install both executables in ~/.local/bin and their systemd user units. ",
                    "Updating replaces the files and restarts a running broker.")))
                .push(action(label, !s.requests.busy, Action::Install))
                .push(text("Connection").size(19))
                .push(text(remote_commander::socket().display().to_string()).font(Font::MONOSPACE).size(14).color(p.primary))
                .push(text("The server runs independently of this window until you stop it or end your user session."))
                .push(text("First request").size(19))
                .push(text("Save a permission, then call remote-command from your terminal. Unmatched requests are denied."))
                .push(button("Configure permissions").on_press(Msg::Page(Page::Permissions)).padding(10));
        }
        Page::Permissions => {
            let rule = store::Rule {
                id: 0,
                command: s.command.trim().to_owned(),
                project: s.project.clone(),
                ask: s.mode == Mode::Ask,
            };
            let save = action(
                "Save permission",
                !s.requests.busy && !s.command.trim().is_empty(),
                if s.mode == Mode::Deny {
                    Action::Deny(rule.command)
                } else {
                    Action::Save(rule)
                },
            );
            let (hints, placeholder) = if s.mode == Mode::Deny {
                (
                    "Deny applies last, across all projects. Enter a name alone for all arguments, or literal words with an optional final * for zero or more extra arguments.",
                    "Deny pattern, e.g. gh auth status *",
                )
            } else {
                (
                    "Use * for any number of characters and ? for one. All arguments are allowed unless a deny rule matches. Commands can reveal credentials.",
                    "Command name or pattern, e.g. gh or git-*",
                )
            };
            let command = text_input(placeholder, &s.command)
                .style(input_style)
                .on_input(Msg::Command)
                .padding(10);
            let project = text_input(
                "Optional project path (client-reported, unverified)",
                &s.project,
            )
            .style(input_style)
            .on_input(Msg::Project)
            .padding(10);
            let ask = radio("Ask every time", Mode::Ask, Some(s.mode), Msg::Mode);
            let always = radio("Always allow", Mode::Allow, Some(s.mode), Msg::Mode);
            let deny = radio("Deny", Mode::Deny, Some(s.mode), Msg::Mode);
            content = content
                .push(text("Add a command").size(22))
                .push(text(hints).size(15).color(muted))
                .push(command);
            if s.mode != Mode::Deny {
                content = content.push(project);
            }
            content = content
                .push(
                    row![ask, always, deny, space::horizontal(), save]
                        .spacing(16)
                        .align_y(Center),
                )
                .push(text("Saved permissions").size(19));
            if let Some(data) = snap {
                if data.rules.is_empty() {
                    content = content.push(text("No commands are allowed yet.").color(muted))
                }
                for r in &data.rules {
                    content = content.push(
                        row![
                            text(if r.ask { "ASK" } else { "ALLOW" })
                                .size(13)
                                .color(if r.ask { p.warning } else { p.success })
                                .width(65),
                            column![
                                text(&r.command).font(Font::MONOSPACE).size(14),
                                text(if r.project.is_empty() {
                                    "All projects"
                                } else {
                                    &r.project
                                })
                                .size(13)
                                .color(muted)
                            ]
                            .spacing(4)
                            .width(Fill),
                            action(
                                if r.ask {
                                    "Always allow"
                                } else {
                                    "Ask every time"
                                },
                                !s.requests.busy,
                                Action::ToggleApproval(r.clone())
                            ),
                            action("Remove", !s.requests.busy, Action::Delete(r.id))
                        ]
                        .align_y(Center)
                        .spacing(10),
                    )
                }
                if !data.denials.is_empty() {
                    content = content.push(text("Deny rules · all projects").size(19));
                    for d in &data.denials {
                        content = content.push(
                            row![
                                text("DENY").size(13).color(p.danger).width(65),
                                text(&d.pattern).font(Font::MONOSPACE).size(14).width(Fill),
                                action("Remove", !s.requests.busy, Action::RemoveDenial(d.id))
                            ]
                            .align_y(Center)
                            .spacing(10),
                        );
                    }
                }
            }
        }
        Page::Activity if s.review.is_some() => {
            // Never approve by position in a list that refreshes under the pointer.
            let selected = snap.and_then(|data| {
                data.history
                    .iter()
                    .find(|e| Some(e.id) == s.review && e.status == "Pending")
            });
            content = content.push(text("Review host command").size(22));
            if let Some(e) = selected {
                content = content
                    .push(text(format!(
                        "Request #{} at {} runs from / with your account’s access.",
                        e.id, e.time
                    )))
                    .push(
                        container(scrollable(
                            text(&e.label)
                                .font(Font::MONOSPACE)
                                .size(16)
                                .wrapping(text::Wrapping::WordOrGlyph)
                                .width(Fill),
                        ))
                        .max_height(200)
                        .width(Fill),
                    );
                let mut actions = row![
                    action(
                        "Deny",
                        !s.requests.busy,
                        Action::Decide(e.id, Decision::Deny)
                    ),
                    action(
                        "Allow once",
                        !s.requests.busy,
                        Action::Decide(e.id, Decision::Once)
                    )
                ]
                .spacing(12);
                if let Some(rule) =
                    snap.and_then(|data| data.rules.iter().find(|r| r.ask && Some(r.id) == e.rule))
                {
                    let scope = if rule.project.is_empty() {
                        "all projects"
                    } else {
                        &rule.project
                    };
                    content = content.push(
                        text(format!(
                            "Always allow applies to every request matching “{}” in {}.",
                            rule.command, scope
                        ))
                        .size(15)
                        .color(p.warning),
                    );
                    actions = actions.push(action(
                        "Always allow",
                        !s.requests.busy,
                        Action::Decide(e.id, Decision::Always(rule.clone())),
                    ));
                }
                content = content.push(actions);
            } else {
                content = content.push(text("This request is no longer pending."));
            }
            content = content.push(
                button("Back to activity")
                    .on_press(Msg::Review(None))
                    .padding(10),
            );
        }
        Page::Activity => {
            let filter = text_input("Search last 8 hours", &s.filter)
                .style(input_style)
                .on_input(Msg::Filter)
                .width(240)
                .padding(8);
            let note = format!(
                "Up to {} requests  /  Pending approvals always shown first  /  Approvals expire after 60 seconds",
                store::ACTIVITY_LIMIT
            );
            content = content
                .push(
                    row![text("Last 8 hours").size(22), space::horizontal(), filter]
                        .align_y(Center),
                )
                .push(text(note).size(14).color(muted));
            let searching = snap.is_none_or(|data| data.filter != s.filter);
            let mut shown = 0;
            if let Some(data) = snap {
                for e in &data.history {
                    if searching && e.status != "Pending" {
                        continue;
                    }
                    shown += 1;
                    let mut line = row![
                        text(&e.time).size(14).font(Font::MONOSPACE).color(muted),
                        text(command_preview(&e.label))
                            .size(15)
                            .font(Font::MONOSPACE)
                            .wrapping(text::Wrapping::WordOrGlyph)
                            .width(Fill)
                    ]
                    .align_y(Center)
                    .spacing(16);
                    if e.status == "Pending" {
                        line = line.push(
                            button("Review")
                                .on_press(Msg::Review(Some(e.id)))
                                .padding([9, 16]),
                        );
                    } else {
                        line = line.push(text(&e.status).size(15).color(match e.status.as_str() {
                            "Exit 0" => p.success,
                            "Running" | "Approved" => p.primary,
                            _ => p.danger,
                        }));
                    }
                    content = content.push(line);
                }
            }
            if shown == 0 {
                content = content.push(
                    container(
                        text(if searching {
                            "Searching…"
                        } else if s.filter.is_empty() {
                            "No recent requests"
                        } else {
                            "No matches"
                        })
                        .color(muted),
                    )
                    .center_x(Fill)
                    .padding(48),
                )
            }
        }
    }
    let pattern = svg(s.pattern.clone())
        .width(Fill)
        .height(Fill)
        .content_fit(iced::ContentFit::Cover)
        .style(move |_, _| svg::Style {
            color: Some(p.primary),
        })
        .opacity(0.12_f32);
    root = root.push(
        container(stack![
            pattern,
            scrollable(content.padding(17))
                .id("page")
                .width(Fill)
                .height(Fill)
        ])
        .padding(5)
        .clip(true)
        .themed(s.theme.container())
        .width(Fill)
        .height(Fill),
    );
    container(root).padding(26).width(Fill).height(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_pending_requests_surface_an_unfocused_window() {
        let (mut s, _) = boot(Arc::new(include_str!("../theme.toml").parse().unwrap()));
        s.page = Page::Permissions;
        let window = s.window.unwrap();
        let _ = update(&mut s, Msg::Focus(window, true));
        let _ = show_pending(&mut s, 1);
        assert_eq!(s.page, Page::Permissions);
        let _ = update(&mut s, Msg::Focus(window, false));
        let _ = show_pending(&mut s, 1);
        assert_eq!(s.page, Page::Permissions);

        let snapshot = |status: &str| Msg::Done {
            poll: true,
            result: Ok(Snapshot {
                installed: true,
                active: Ok(true),
                rules: vec![],
                denials: vec![],
                notice: None,
                filter: String::new(),
                history: vec![store::Entry {
                    id: 2,
                    status: status.into(),
                    time: String::new(),
                    label: "printf hello".into(),
                    rule: None,
                }],
            }),
        };
        let _ = update(&mut s, snapshot("Running"));
        assert_eq!(s.page, Page::Permissions);
        let _ = update(&mut s, snapshot("Pending"));
        assert_eq!(s.page, Page::Activity);
        assert_eq!(s.last_pending, 2);

        s.tray = true;
        let id = s.window.unwrap();
        let _ = update(&mut s, Msg::Close(id));
        let _ = update(&mut s, Msg::Pending(2));
        assert!(s.window.is_none());
        let _ = update(&mut s, Msg::Pending(3));
        assert!(s.window.is_some());
        assert_eq!(s.page, Page::Activity);
    }

    #[test]
    fn previews_bound_multiline_and_unicode_commands() {
        assert_eq!(command_preview("gh status"), "gh status");
        assert_eq!(command_preview("gh\npr\tview"), "gh pr view");
        let prefix = "界".repeat(100);
        assert_eq!(command_preview(&prefix), prefix);
        let long = format!("{prefix}{}", "x".repeat(16000));
        assert_eq!(command_preview(&long), format!("{prefix}…"));
    }

    #[test]
    fn refresh_keeps_controls_enabled_and_deduplicates_ticks() {
        let mut requests = Requests::default();
        assert!(requests.begin(true));
        assert!(!requests.busy);
        assert!(!requests.begin(true));
        assert!(requests.finish(true));
        assert!(!requests.busy);
    }

    #[test]
    fn click_supersedes_refresh_in_either_completion_order() {
        for poll_first in [true, false] {
            let mut requests = Requests::default();
            assert!(requests.begin(true));
            assert!(requests.begin(false));
            assert!(requests.busy);
            assert!(!requests.begin(false));
            assert!(!requests.begin(true));
            assert_eq!(requests.finish(poll_first), !poll_first);
            assert_eq!(requests.busy, poll_first);
            assert_eq!(requests.finish(!poll_first), poll_first);
            assert!(!requests.busy);
            assert!(requests.begin(true));
            assert!(requests.finish(true));
        }
    }
}
