//! The window: apps, processes and performance, and ending things.

use crate::apps::{self, Catalog, Entry, Group, Kind};
use crate::end::{self, Target};
use crate::performance::Performance;
use crate::read::{Process, Reader, Snapshot};
use crate::table::{memory, percent, Item, Row, Table};
use crate::{ui, APP_ID};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const HELPER: &str = "/usr/libexec/splash-task-manager-helper";

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub pages: adw::ViewStack,
    pub apps: Rc<Table>,
    pub processes: Rc<Table>,
    pub performance: Performance,
    pub search: gtk::SearchEntry,
    search_bar: gtk::SearchBar,
    toasts: adw::ToastOverlay,
    bar: gtk::Revealer,
    chosen: gtk::Label,
    pub snapshot: RefCell<Snapshot>,
    pub groups: RefCell<Vec<Group>>,
    catalog: RefCell<Arc<Catalog>>,
    icons: RefCell<HashMap<String, Option<gio::Icon>>>,
    users: RefCell<HashMap<u32, String>>,
    me: u32,
    /// an open dialog, told of every new snapshot
    follow: RefCell<Option<Rc<dyn Fn()>>>,
    monitor: gio::AppInfoMonitor,
    settings: ui::Settings,
    /// how often it was measured
    pub rounds: Cell<u32>,
}

/// What is ended: an app or one process.
#[derive(Clone)]
pub struct Victim {
    pub name: String,
    pub kind: Kind,
    pub session: bool,
    /// the ones to ask, and all of them
    pub tops: Vec<Target>,
    pub all: Vec<Target>,
}

pub fn startup(app: &adw::Application) {
    glib::set_application_name("Task Manager");
    gtk::Window::set_default_icon_name(APP_ID);
    ui::style(include_str!("style.css"));
    ui::about!(app, APP_ID, "Task Manager");
    app.connect_window_removed(|_, win| {
        if WINDOW.with_borrow(|w| w.as_ref().is_some_and(|w| w.window.upcast_ref::<gtk::Window>() == win)) {
            drop(WINDOW.take());
        }
    });
    // ended with the session: before GTK goes, not after
    app.connect_shutdown(|_| drop(WINDOW.take()));
    app.set_accels_for_action("window.close", &["<Control>w", "<Control>q"]);
}

thread_local! {
    /// Everything inside only knows it weakly: this keeps it, until it is closed.
    static WINDOW: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) };
}

pub fn activate(app: &adw::Application) -> Rc<Window> {
    let w = WINDOW.with_borrow(Clone::clone).unwrap_or_else(|| {
        let w = Window::new(app);
        WINDOW.replace(Some(w.clone()));
        w
    });
    w.window.present();
    w
}

/// The installed apps. The main thread reads them: GIO keeps them there.
pub(crate) fn installed() -> Arc<Catalog> {
    let all = gio::AppInfo::all().into_iter().filter_map(|a| {
        Some(Entry {
            id: a.id()?.into(),
            name: a.display_name().into(),
            icon: a.icon().and_then(|i| gtk::prelude::IconExt::to_string(&i)).map(Into::into),
            command: a.commandline()?.to_str()?.to_string(),
            hidden: !a.should_show(),
        })
    });
    Arc::new(Catalog::new(all.collect(), |p| glib::find_program_in_path(p).map(|p| p.canonicalize().unwrap_or(p))))
}

fn group_key(g: &Group) -> String {
    format!("g:{}", g.key)
}

fn process_key(p: &Process) -> String {
    format!("p:{}", p.target())
}

fn many(n: usize) -> String {
    if n == 1 { String::new() } else { format!("{n} processes") }
}

fn state(c: char) -> &'static str {
    match c {
        'R' => "Running",
        'D' => "Waiting for a disk or device",
        'T' | 't' => "Paused",
        'Z' => "Ended, not cleared up yet",
        _ => "Waiting for something to do",
    }
}

impl Window {
    pub fn new(app: &adw::Application) -> Rc<Window> {
        let settings = ui::Settings::open("splash-task-manager");
        let (apps, processes, performance) = (Table::new(true), Table::new(false), Performance::new());
        let pages = adw::ViewStack::new();
        pages.add_titled_with_icon(&apps.widget, Some("apps"), "Apps", "view-grid-symbolic");
        pages.add_titled_with_icon(&processes.widget, Some("processes"), "Processes", "view-list-symbolic");
        pages.add_titled_with_icon(&performance.widget, Some("performance"), "Performance", "power-profile-performance-symbolic");

        let switcher = adw::ViewSwitcher::builder().stack(&pages).policy(adw::ViewSwitcherPolicy::Wide).build();
        let below = adw::ViewSwitcherBar::builder().stack(&pages).build();
        let header = adw::HeaderBar::builder().title_widget(&switcher).build();
        let find = gtk::ToggleButton::builder().icon_name("system-search-symbolic").tooltip_text("Search (Ctrl+F)").build();
        header.pack_start(&find);
        let menu = gio::Menu::new();
        menu.append(Some("_About Task Manager"), Some("app.about"));
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Main Menu").primary(true).menu_model(&menu).build());

        let search = gtk::SearchEntry::builder().placeholder_text("Name, ID or command").hexpand(true).build();
        let search_bar = gtk::SearchBar::builder().child(&adw::Clamp::builder().maximum_size(420).child(&search).build()).build();
        search_bar.connect_entry(&search);
        find.bind_property("active", &search_bar, "search-mode-enabled").bidirectional().sync_create().build();

        let chosen = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let bar = gtk::Box::builder().spacing(8).css_classes(["toolbar"]).build();
        bar.append(&chosen);
        bar.append(&gtk::Button::builder().label("Details").action_name("win.details").build());
        bar.append(&gtk::Button::builder().label("End…").action_name("win.end").css_classes(["destructive-action"]).build());
        let bar = gtk::Revealer::builder().child(&bar).transition_type(gtk::RevealerTransitionType::SlideUp).build();

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));
        let view = adw::ToolbarView::builder().content(&toasts).build();
        view.add_top_bar(&header);
        view.add_top_bar(&search_bar);
        view.add_bottom_bar(&bar);
        view.add_bottom_bar(&below);
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Task Manager")
            .content(&view)
            .default_width(settings.int("width", 860))
            .default_height(settings.int("height", 640))
            .width_request(360)
            .height_request(320)
            .build();
        search_bar.set_key_capture_widget(Some(&window));
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 620sp").unwrap());
        narrow.add_setter(&below, "reveal", Some(&true.to_value()));
        narrow.add_setter(&header, "title-widget", Some(&adw::WindowTitle::new("Task Manager", "").to_value()));
        apps.narrow(&narrow);
        processes.narrow(&narrow);
        window.add_breakpoint(narrow);

        let w = Rc::new(Window {
            window,
            pages,
            apps,
            processes,
            performance,
            search,
            search_bar,
            toasts,
            bar,
            chosen,
            snapshot: RefCell::default(),
            groups: RefCell::default(),
            catalog: RefCell::new(installed()),
            icons: RefCell::default(),
            users: RefCell::default(),
            // SAFETY: only asks
            me: unsafe { libc::getuid() },
            follow: RefCell::default(),
            monitor: gio::AppInfoMonitor::get(),
            settings,
            rounds: Cell::new(0),
        });
        w.connect(app);
        w.measure();
        w
    }

    fn connect(self: &Rc<Self>, app: &adw::Application) {
        let on = |f: fn(&Rc<Window>)| {
            let me = Rc::downgrade(self);
            move || {
                if let Some(w) = me.upgrade() {
                    f(&w);
                }
            }
        };
        ui::action(app, &self.window, "win", "find", &["<Control>f"], on(|w| w.search_bar.set_search_mode(!w.search_bar.is_search_mode())));
        ui::action(app, &self.window, "win", "end", &["Delete"], on(|w| w.end_selected(false)));
        ui::action(app, &self.window, "win", "force", &["<Shift>Delete"], on(|w| w.end_selected(true)));
        ui::action(app, &self.window, "win", "details", &["<Alt>Return"], on(|w| w.details()));
        for (i, page) in ["apps", "processes", "performance"].into_iter().enumerate() {
            let p = self.pages.clone();
            ui::action(app, &self.window, "win", page, &[&format!("<Alt>{}", i + 1)], move || p.set_visible_child_name(page));
        }
        if let Some(p) = self.settings.string("page") {
            if self.pages.child_by_name(&p).is_some() {
                self.pages.set_visible_child_name(&p);
            }
        }
        let f = on(|w| w.chosen_changed());
        self.pages.connect_visible_child_notify(move |_| f());
        for t in [&self.apps, &self.processes] {
            let f = on(|w| w.chosen_changed());
            t.connect_chosen(f);
            let f = on(|w| w.details());
            t.view.connect_activate(move |_, _| f());
            let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            let me = Rc::downgrade(self);
            click.connect_pressed(move |g, _, x, y| {
                if let Some(w) = me.upgrade() {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    w.menu(x, y);
                }
            });
            t.view.add_controller(click);
        }
        let me = Rc::downgrade(self);
        self.search.connect_search_changed(move |s| {
            if let Some(w) = me.upgrade() {
                w.apps.search(&s.text());
                w.processes.search(&s.text());
                // there is nothing to find on the other page
                if !s.text().is_empty() && w.table().is_none() {
                    w.pages.set_visible_child_name("processes");
                }
            }
        });
        let f = on(|w| {
            w.catalog.replace(installed());
            w.icons.borrow_mut().clear();
        });
        let handler = Cell::new(Some(self.monitor.connect_changed(move |_| f())));
        let me = Rc::downgrade(self);
        self.window.connect_close_request(move |win| {
            if let Some(w) = me.upgrade() {
                if !win.is_maximized() {
                    w.settings.set_int("width", win.width());
                    w.settings.set_int("height", win.height());
                }
                w.settings.set_string("page", &w.pages.visible_child_name().unwrap_or_default());
                if let Some(h) = handler.take() {
                    w.monitor.disconnect(h);
                }
            }
            glib::Propagation::Proceed
        });
        self.chosen_changed();
    }

    /// Measures every second, for as long as the window is there.
    fn measure(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut reader = Reader::new("/");
            // the first numbers are of the time between two looks: that is short
            let mut wait = 250;
            loop {
                let Some(w) = me.upgrade() else { return };
                if w.window.application().is_none() && w.rounds.get() > 0 {
                    return;
                }
                // nobody sees it
                if !w.window.is_suspended() {
                    let (catalog, uid) = (w.catalog.borrow().clone(), w.me);
                    drop(w);
                    let done = gio::spawn_blocking(move || {
                        let s = reader.read(true);
                        let g = apps::group(&s.processes, &catalog, uid);
                        (reader, s, g)
                    });
                    let Ok((r, s, g)) = done.await else { return };
                    reader = r;
                    let Some(w) = me.upgrade() else { return };
                    w.show(s, g);
                } else {
                    drop(w);
                }
                glib::timeout_future(Duration::from_millis(wait)).await;
                wait = 1000;
            }
        });
    }

    fn show(&self, s: Snapshot, groups: Vec<Group>) {
        let items = groups.iter().map(|g| self.group_item(g, &s.processes)).collect();
        self.apps.update(items);
        let mut icons = vec![None; s.processes.len()];
        for g in &groups {
            g.members.iter().for_each(|i| icons[*i] = g.icon.as_deref());
        }
        self.processes.update(s.processes.iter().zip(icons).map(|(p, i)| self.process_item(p, i)).collect());
        // the first time there is nothing to compare with
        if self.rounds.get() > 0 {
            self.performance.update(&s);
        }
        self.snapshot.replace(s);
        self.groups.replace(groups);
        self.rounds.set(self.rounds.get() + 1);
        let f = self.follow.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    fn icon(&self, name: Option<&str>) -> Option<gio::Icon> {
        let key = name.unwrap_or("application-x-executable-symbolic");
        self.icons.borrow_mut().entry(key.into()).or_insert_with(|| gio::Icon::for_string(key).ok()).clone()
    }

    fn group_item(&self, g: &Group, all: &[Process]) -> Item {
        let parts = || g.members.iter().map(|i| &all[*i]);
        let names: Vec<String> = parts().map(|p| format!("{} {}", p.pid, p.title())).collect();
        Item {
            key: group_key(g),
            name: g.name.clone(),
            detail: many(g.members.len()),
            icon: self.icon(g.icon.as_deref()),
            kind: g.kind,
            pid: 0,
            user: String::new(),
            cpu: parts().map(|p| p.cpu).sum::<f64>().min(100.0),
            memory: parts().map(|p| p.memory).sum(),
            disk: parts().filter_map(|p| p.disk).reduce(|a, b| a + b),
            words: format!("{} {}", g.name, names.join(" ")).to_lowercase(),
        }
    }

    fn process_item(&self, p: &Process, icon: Option<&str>) -> Item {
        let user = self.user(p.uid);
        Item {
            key: process_key(p),
            name: p.title().into(),
            detail: String::new(),
            icon: self.icon(icon),
            kind: if p.uid == self.me { Kind::App } else { Kind::System },
            pid: p.pid,
            cpu: p.cpu,
            memory: p.memory,
            disk: p.disk,
            words: format!("{} {} {} {user}", p.pid, p.title(), p.command.join(" ")).to_lowercase(),
            user,
        }
    }

    fn user(&self, uid: u32) -> String {
        let name = |uid| {
            let all = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
            let found = all.lines().map(|l| l.split(':').collect::<Vec<_>>()).find(|f| f.get(2).is_some_and(|u| u.parse() == Ok(uid)));
            found.map_or_else(|| format!("{uid}"), |f| f[0].to_string())
        };
        self.users.borrow_mut().entry(uid).or_insert_with(|| name(uid)).clone()
    }

    /// The list that is on the screen, if there is one.
    pub fn table(&self) -> Option<&Rc<Table>> {
        match self.pages.visible_child_name().as_deref() {
            Some("apps") => Some(&self.apps),
            Some("processes") => Some(&self.processes),
            _ => None,
        }
    }

    fn selected(&self) -> Option<Row> {
        self.table()?.selected()
    }

    fn chosen_changed(&self) {
        let row = self.selected();
        self.bar.set_reveal_child(row.is_some());
        if let Some(r) = &row {
            self.chosen.set_label(&r.name());
        }
        for a in ["end", "force", "details"] {
            if let Some(a) = self.window.lookup_action(a).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(row.is_some());
            }
        }
    }

    fn menu(self: &Rc<Self>, x: f64, y: f64) {
        let Some(t) = self.table().cloned() else { return };
        if t.select_at(x, y).is_none() {
            return;
        }
        t.hold(30);
        let m = gio::Menu::new();
        m.append(Some("_Details"), Some("win.details"));
        let end = gio::Menu::new();
        end.append(Some("_End…"), Some("win.end"));
        end.append(Some("_Force Quit…"), Some("win.force"));
        m.append_section(None, &end);
        let p = gtk::PopoverMenu::from_model(Some(&m));
        p.set_parent(&t.view);
        p.set_has_arrow(false);
        p.set_halign(gtk::Align::Start);
        p.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        p.connect_closed(move |p| {
            t.hold(1);
            let p = p.clone();
            // what was chosen comes after this
            glib::idle_add_local_once(move || p.unparent());
        });
        p.popup();
    }

    /// What a row stands for now.
    pub fn victim(&self, key: &str) -> Option<Victim> {
        let s = self.snapshot.borrow();
        let all = &s.processes;
        if let Some(g) = self.groups.borrow().iter().find(|g| group_key(g) == key) {
            let of = |i: &usize| all[*i].target();
            // the desktop goes with its first program
            let (tops, members) = if g.session {
                let t: Vec<Target> = g.members.iter().filter(|i| all[**i].title() == "wayfire").map(of).collect();
                (t.clone(), t)
            } else {
                (g.tops(all), g.members.iter().map(of).collect())
            };
            return Some(Victim { name: g.name.clone(), kind: g.kind, session: g.session, tops, all: members });
        }
        let p = all.iter().find(|p| process_key(p) == key)?;
        let kind = if p.uid == self.me { Kind::App } else { Kind::System };
        Some(Victim { name: p.title().into(), kind, session: apps::is_desktop(p), tops: vec![p.target()], all: vec![p.target()] })
    }

    /// Why something cannot be ended at all.
    fn refused(&self, v: &Victim) -> bool {
        let s = self.snapshot.borrow();
        v.all.is_empty() || v.all.iter().any(|t| t.pid <= 1) || s.processes.iter().any(|p| p.kernel && v.all.contains(&p.target()))
    }

    fn end_selected(self: &Rc<Self>, force: bool) {
        if let Some(r) = self.selected() {
            self.ask(&r.key(), force);
        }
    }

    pub fn ask(self: &Rc<Self>, key: &str, force: bool) {
        let Some(v) = self.victim(key) else { return };
        if self.refused(&v) {
            self.toast(&format!("{} is the heart of the system and cannot be ended", v.name));
            return;
        }
        let what = if force { "Force" } else { "End" };
        let title = if force { format!("Force “{}” to Quit?", v.name) } else { format!("End “{}”?", v.name) };
        let body = match (v.session, v.kind) {
            (true, _) => "This is part of the desktop. You will probably be logged out, and all your apps close. Anything not saved is lost.",
            (_, Kind::System) => "The system started this. Something may stop working until the computer is restarted.",
            _ => "Anything not saved in it is lost.",
        };
        let d = adw::AlertDialog::new(Some(&title), Some(body));
        d.add_responses(&[("no", "_Cancel"), ("yes", if force { "_Force Quit" } else { "_End" })]);
        d.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("no"));
        d.set_close_response("no");
        d.set_widget_name(what);
        let (me, key) = (Rc::downgrade(self), key.to_string());
        d.connect_response(Some("yes"), move |_, _| {
            let Some(w) = me.upgrade() else { return };
            // it may have started more, or be gone, since the question came
            if let Some(v) = w.victim(&key) {
                glib::spawn_future_local(async move { w.end(v, force).await });
            }
        });
        d.present(Some(&self.window));
    }

    pub async fn end(self: Rc<Self>, v: Victim, force: bool) {
        let targets = if force { &v.all } else { &v.tops };
        let mut others = Vec::new();
        for t in targets {
            match end::signal(*t, force) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => others.push(t.to_string()),
                Err(e) => return self.toast(&format!("{} was not ended: {e}", v.name)),
            }
        }
        if !others.is_empty() {
            if let Err(e) = as_administrator(others, force).await {
                return self.toast(&format!("{} was not ended: {e}", v.name));
            }
        }
        // some need a moment to put things away; others never listen
        for _ in 0..if force { 8 } else { 20 } {
            glib::timeout_future(Duration::from_millis(250)).await;
            if !targets.iter().any(|t| alive(*t)) {
                return self.toast(&format!("{} was ended", v.name));
            }
        }
        if force {
            return self.toast(&format!("{} waits for a disk or device, and ends after that", v.name));
        }
        let t = adw::Toast::builder().title(format!("{} is still running", glib::markup_escape_text(&v.name))).button_label("Force Quit").timeout(12).priority(adw::ToastPriority::High).build();
        let me = Rc::downgrade(&self);
        t.connect_button_clicked(move |_| {
            if let Some(w) = me.upgrade() {
                let v = v.clone();
                glib::spawn_future_local(async move { w.end(v, true).await });
            }
        });
        self.toasts.add_toast(t);
    }

    fn toast(&self, text: &str) {
        // it answers what was just done: not after the message before it
        self.toasts.add_toast(adw::Toast::builder().title(glib::markup_escape_text(text)).priority(adw::ToastPriority::High).build());
    }

    fn details(self: &Rc<Self>) {
        if let Some(r) = self.selected() {
            self.details_of(&r.key());
        }
    }

    pub fn details_of(self: &Rc<Self>, key: &str) -> Option<adw::Dialog> {
        let nav = adw::NavigationView::new();
        let d = adw::Dialog::builder().title("Details").content_width(460).content_height(560).child(&nav).build();
        let (page, follow) = self.details_page(key, &nav)?;
        nav.add(&page);
        let all: Rc<RefCell<Vec<(adw::NavigationPage, Rc<dyn Fn()>)>>> = Rc::new(RefCell::new(vec![(page, follow)]));
        // one of its processes, on a page after it
        let (me, a, n) = (Rc::downgrade(self), all.clone(), nav.downgrade());
        let open = gio::SimpleAction::new("open", Some(glib::VariantTy::STRING));
        open.connect_activate(move |_, key| {
            let (Some(w), Some(n), Some(key)) = (me.upgrade(), n.upgrade(), key.and_then(|k| k.str())) else { return };
            if let Some((page, follow)) = w.details_page(key, &n) {
                n.push(&page);
                a.borrow_mut().push((page, follow));
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&open);
        d.insert_action_group("details", Some(&actions));
        let a = all.clone();
        nav.connect_popped(move |_, p| a.borrow_mut().retain(|(page, _)| page != p));
        let a = all.clone();
        self.follow.replace(Some(Rc::new(move || {
            let now: Vec<_> = a.borrow().iter().map(|(_, f)| f.clone()).collect();
            now.iter().for_each(|f| f());
        })));
        let me = Rc::downgrade(self);
        d.connect_closed(move |_| {
            if let Some(w) = me.upgrade() {
                w.follow.take();
            }
        });
        d.present(Some(&self.window));
        Some(d)
    }

    fn details_page(self: &Rc<Self>, key: &str, nav: &adw::NavigationView) -> Option<(adw::NavigationPage, Rc<dyn Fn()>)> {
        let of_app = key.starts_with("g:");
        let table = if of_app { &self.apps } else { &self.processes };
        let item = table.item(key)?;
        let content = adw::PreferencesPage::new();
        let head = adw::PreferencesGroup::new();
        let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        if let Some(i) = &item.icon {
            top.append(&gtk::Image::builder().gicon(i).pixel_size(64).build());
        }
        top.append(&gtk::Label::builder().label(&item.name).css_classes(["title-2"]).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build());
        head.add(&top);
        content.add(&head);

        let uses = adw::PreferencesGroup::new();
        let fact = |g: &adw::PreferencesGroup, title: &str, value: &str| {
            let v = gtk::Label::builder().label(value).css_classes(["dim-label", "numeric"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
            let r = adw::ActionRow::builder().title(title).build();
            r.add_suffix(&v);
            g.add(&r);
            v
        };
        let numbers = [fact(&uses, "Processor", ""), fact(&uses, "Memory", ""), fact(&uses, "Disk", "")];
        content.add(&uses);

        let list = adw::PreferencesGroup::new();
        let status = if of_app {
            list.set_title("Processes");
            None
        } else {
            let s = self.snapshot.borrow();
            let p = s.processes.iter().find(|p| process_key(p) == key)?;
            let status = fact(&uses, "Status", "");
            fact(&uses, "ID", &p.pid.to_string());
            fact(&uses, "User", &self.user(p.uid));
            if let Some(up) = s.processes.iter().find(|u| u.pid == p.parent) {
                fact(&uses, "Started by", up.title());
            }
            // SAFETY: only asks
            let hertz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
            let began = glib::DateTime::now_local().and_then(|n| n.add_seconds(-(s.cpu.uptime.saturating_sub(p.start / hertz) as f64))).and_then(|t| t.format("%-d %B, %H:%M"));
            if let Ok(t) = began {
                fact(&uses, "Began", &t);
            }
            if !p.command.is_empty() {
                let l = gtk::Label::builder().label(p.command.join(" ")).selectable(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).lines(8).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["monospace", "card", "command"]).build();
                list.set_title("Command");
                list.add(&l);
                content.add(&list);
            }
            Some(status)
        };
        if of_app {
            content.add(&list);
        }

        let end = gtk::Button::builder().label("End…").css_classes(["pill", "destructive-action"]).halign(gtk::Align::Center).build();
        let (me, k) = (Rc::downgrade(self), key.to_string());
        end.connect_clicked(move |_| {
            if let Some(w) = me.upgrade() {
                w.ask(&k, false);
            }
        });
        let last = adw::PreferencesGroup::new();
        last.add(&end);
        content.add(&last);

        let view = adw::ToolbarView::builder().content(&content).build();
        view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        let page = adw::NavigationPage::builder().title(&item.name).child(&view).build();

        let (me, key) = (Rc::downgrade(self), key.to_string());
        let rows: RefCell<Vec<(String, adw::ActionRow, gtk::Label)>> = RefCell::default();
        let more = gtk::Label::builder().css_classes(["dim-label", "caption"]).margin_top(6).build();
        let nav = nav.downgrade();
        let follow: Rc<dyn Fn()> = Rc::new(move || {
            let Some(w) = me.upgrade() else { return };
            if nav.upgrade().is_none() {
                return;
            }
            let table = if of_app { &w.apps } else { &w.processes };
            let Some(now) = table.item(&key) else {
                // it ended: the last numbers stay, there is nothing to end any more
                end.set_sensitive(false);
                end.set_label("Ended");
                return;
            };
            end.set_sensitive(true);
            end.set_label("End…");
            let disk = now.disk_text();
            let none = if now.disk.is_none() { "Not known" } else { "0 KB/s" };
            for (l, v) in numbers.iter().zip([percent(now.cpu), memory(now.memory), if disk.is_empty() { none.into() } else { disk }]) {
                l.set_label(&v);
            }
            let s = w.snapshot.borrow();
            if let Some(l) = &status {
                if let Some(p) = s.processes.iter().find(|p| process_key(p) == key) {
                    l.set_label(state(p.state));
                }
                return;
            }
            let groups = w.groups.borrow();
            let Some(g) = groups.iter().find(|g| group_key(g) == key) else { return };
            const MOST: usize = 60;
            let mut parts: Vec<&Process> = g.members.iter().map(|i| &s.processes[*i]).collect();
            let hidden = parts.len().saturating_sub(MOST);
            if hidden > 0 {
                parts.sort_by_key(|p| std::cmp::Reverse(p.memory));
                parts.truncate(MOST);
                parts.sort_by_key(|p| p.pid);
            }
            let mut rows = rows.borrow_mut();
            let keys: Vec<String> = parts.iter().map(|p| process_key(p)).collect();
            rows.retain(|(k, r, _)| keys.contains(k) || { list.remove(r); false });
            for p in parts {
                let k = process_key(p);
                if !rows.iter().any(|r| r.0 == k) {
                    let r = adw::ActionRow::builder().title(glib::markup_escape_text(p.title())).subtitle(p.pid.to_string()).activatable(true).action_name("details.open").action_target(&k.to_variant()).build();
                    let l = gtk::Label::builder().css_classes(["dim-label", "numeric"]).build();
                    r.add_suffix(&l);
                    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    list.add(&r);
                    rows.push((k.clone(), r, l));
                }
                if let Some(r) = rows.iter().find(|r| r.0 == k) {
                    r.2.set_label(&format!("{} · {}", percent(p.cpu), memory(p.memory)));
                }
            }
            if hidden > 0 && more.parent().is_none() {
                list.add(&more);
            }
            more.set_visible(hidden > 0);
            more.set_label(&format!("and {hidden} smaller ones"));
        });
        follow();
        Some((page, follow))
    }
}

fn alive(t: Target) -> bool {
    std::fs::read_to_string(format!("/proc/{}/stat", t.pid)).is_ok_and(|s| {
        // one that ended and waits for its parent to notice is gone
        end::start_of(&s) == Some(t.start) && !s[s.rfind(')').unwrap_or(0)..].starts_with(") Z")
    })
}

async fn as_administrator(targets: Vec<String>, force: bool) -> Result<(), String> {
    let mut c = vec![HELPER.to_string(), if force { "kill" } else { "term" }.to_string()];
    c.extend(targets);
    let o = gio::spawn_blocking(move || std::process::Command::new("pkexec").args(c).output()).await;
    match o {
        Ok(Ok(o)) if o.status.success() => Ok(()),
        // 126: the question was closed, 127: not allowed
        Ok(Ok(o)) if matches!(o.status.code(), Some(126 | 127)) => Err("that needs the password of an administrator".into()),
        Ok(Ok(o)) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        _ => Err("pkexec is not installed".into()),
    }
}
