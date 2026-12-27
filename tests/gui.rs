//! The window on a display without anybody at it, with programs of its own to
//! find and to end.

use adw::prelude::*;
use gtk::{gio, glib};
use splash_task_manager::apps::Kind;
use splash_task_manager::{gui, ui};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};

fn settle(ms: u64) {
    until(ms, || false);
}

fn until(ms: u64, done: impl Fn() -> bool) -> bool {
    let ctx = glib::MainContext::default();
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        while ctx.iteration(false) {}
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    false
}

/// `SPLASH_SHOTS=<dir>`: keep pictures of the windows.
fn shot(w: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
        let path = Path::new(&dir).join(format!("{name}.png"));
        settle(400);
        w.queue_draw();
        assert!((0..40).any(|_| {
            settle(50);
            ui::screenshot(w, &path)
        }));
    }
}

/// Warnings and criticals from GTK fail the test.
fn strict() {
    glib::log_set_writer_func(|level, fields| {
        if matches!(level, glib::LogLevel::Critical | glib::LogLevel::Warning) {
            let msg = fields.iter().find(|f| f.key() == "MESSAGE").and_then(|f| f.value_str()).unwrap_or("").to_string();
            // the test display has no portals
            if !["portal", "Vulkan", "EGL", "a11y", "accessib", "dconf"].iter().any(|s| msg.contains(s)) {
                eprintln!("GTK complained: {msg}");
                std::process::abort();
            }
        }
        glib::LogWriterOutput::Handled
    });
}

fn all(w: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut v = vec![w.clone()];
    let mut i = 0;
    while i < v.len() {
        let mut c = v[i].first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            v.push(x);
        }
        i += 1;
    }
    v
}

fn labels(w: &impl IsA<gtk::Widget>) -> Vec<String> {
    all(w.upcast_ref()).iter().filter(|w| w.is_mapped()).filter_map(|w| w.downcast_ref::<gtk::Label>().map(|l| l.text().to_string())).collect()
}

fn says(w: &gui::Window, s: &str) -> bool {
    labels(&w.window).iter().any(|l| l.contains(s))
}

/// Presses the button that says so.
fn press(w: &gui::Window, s: &str) {
    let b = all(w.window.upcast_ref()).into_iter().filter_map(|x| x.downcast::<gtk::Button>().ok()).filter(|b| b.is_mapped() && b.is_sensitive()).find(|b| b.label().is_some_and(|l| l.replace('_', "") == s) || labels(b).iter().any(|l| l == s));
    b.unwrap_or_else(|| panic!("no button {s} in {:?}", labels(&w.window))).emit_clicked();
}

fn round(w: &gui::Window) {
    let n = w.rounds.get();
    assert!(until(6000, || w.rounds.get() > n), "it measures");
}

struct Ended(Child);
impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    strict();
    let home = std::env::temp_dir().join(format!("splash-tasks-home-{}", std::process::id()));
    let apps = home.join(".local/share/applications");
    std::fs::create_dir_all(&apps).unwrap();
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
    // an app that never listens, and what it starts
    let script = home.join("deaf");
    std::fs::write(&script, "#!/bin/bash\ntrap '' TERM\nwhile :; do /bin/sleep 0.3; done\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(apps.join("deaf.desktop"), format!("[Desktop Entry]\nType=Application\nName=Deaf & Co\nExec={} %U\n", script.display())).unwrap();
    let mut deaf = Ended(Command::new(&script).spawn().unwrap());
    let mut nap = Ended(Command::new("sleep").arg(format!("4321.{}", std::process::id())).spawn().unwrap());
    // something busy, so that there is something at the top
    let _busy = Ended(Command::new("bash").args(["-c", "while :; do :; done"]).spawn().unwrap());

    adw::init().expect("a display");
    let app = adw::Application::builder().application_id("com.splashos.TaskManager.Test").flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.connect_startup(gui::startup);
    app.register(gio::Cancellable::NONE).unwrap();
    // as the program does: nobody else holds on to the window
    drop(gui::activate(&app));
    settle(1500);
    let w = gui::activate(&app);
    assert!(w.rounds.get() > 0, "it measures by itself");
    assert!(Rc::ptr_eq(&w, &gui::activate(&app)), "one window");
    assert!(until(8000, || w.rounds.get() >= 3));

    // `PART=lists|ending|graphs`: only that, to run them side by side
    let part = std::env::var("PART").ok();
    let does = |p: &str| part.as_deref().is_none_or(|x| x == p);
    if does("lists") {
        lists(&w, &deaf.0, &nap.0);
        searching(&w, &nap.0);
    }
    if does("ending") {
        details(&w);
        ending(&w, &mut deaf.0, &mut nap.0);
    }
    if does("graphs") {
        performance(&w);
        narrow(&w);
    }

    // the size and the page are remembered
    w.pages.set_visible_child_name("processes");
    w.window.close();
    settle(300);
    assert!(app.windows().is_empty());
    let n = w.rounds.get();
    settle(1500);
    assert!(w.rounds.get() <= n + 1, "it stops measuring");
    assert_eq!(Rc::strong_count(&w), 1, "let go");
    drop(w);
    let w = gui::activate(&app);
    assert_eq!(w.pages.visible_child_name().unwrap(), "processes");
    w.window.destroy();
    settle(300);
    let _ = std::fs::remove_dir_all(home);
    println!("gui: passed");
}

fn lists(w: &Rc<gui::Window>, deaf: &Child, nap: &Child) {
    let shown = w.apps.shown();
    let kinds: Vec<Kind> = shown.iter().map(|r| r.item().kind).collect();
    assert!(kinds.windows(2).all(|k| k[0] <= k[1]), "apps, background, system: {kinds:?}");
    assert!(says(w, "Apps") && shown.iter().any(|r| r.item().kind == Kind::System));
    let d = shown.iter().find(|r| r.name() == "Deaf & Co").expect("the app by its name");
    assert_eq!(d.item().kind, Kind::App);
    // the numbers of the groups are those of the processes
    let (g, p): (u64, u64) = (shown.iter().map(|r| r.item().memory).sum(), w.processes.shown().iter().map(|r| r.item().memory).sum());
    assert_eq!(g, p);
    // the busiest is first, within its kind
    for k in [Kind::App, Kind::Background, Kind::System] {
        let c: Vec<f64> = shown.iter().map(|r| r.item()).filter(|i| i.kind == k).map(|i| i.cpu).collect();
        assert!(c.windows(2).all(|c| c[0] >= c[1]), "{c:?}");
    }
    shot(&w.window, "apps");

    w.pages.set_visible_child_name("processes");
    settle(300);
    let rows = w.processes.shown();
    assert_eq!(rows.len(), w.snapshot.borrow().processes.len());
    assert!(rows[0].item().cpu > 1.0, "the busy one is on top");
    let mine = |c: &Child| rows.iter().find(|r| r.item().pid as u32 == c.id()).map(|r| r.name());
    assert_eq!((mine(deaf).as_deref(), mine(nap).as_deref()), (Some("deaf"), Some("sleep")));
    let seen = labels(&w.processes.view);
    assert!(seen.contains(&rows[0].name()) && w.processes.widget.vadjustment().value() == 0.0, "at the top: {seen:?}");
    shot(&w.window, "processes");

    // it stays at the top while the order changes, and where it was scrolled to
    let adj = w.processes.widget.vadjustment();
    for _ in 0..2 {
        round(w);
        settle(100);
        assert_eq!(adj.value(), 0.0);
    }
    adj.set_value(400.0);
    settle(200);
    let at = adj.value();
    assert!(at > 300.0);
    for _ in 0..3 {
        round(w);
        settle(100);
        assert!((adj.value() - at).abs() < 40.0, "{} was {at}", adj.value());
    }
    adj.set_value(0.0);
    settle(100);

    // another column, and back: down, up, and by name
    let columns = w.processes.view.columns();
    let memory = columns.item(4).and_downcast::<gtk::ColumnViewColumn>().unwrap();
    w.processes.view.sort_by_column(Some(&memory), gtk::SortType::Descending);
    let m: Vec<u64> = w.processes.shown().iter().map(|r| r.item().memory).collect();
    assert!(m[0] > 0 && m.windows(2).all(|m| m[0] >= m[1]));
    w.processes.view.sort_by_column(Some(&memory), gtk::SortType::Ascending);
    let m: Vec<u64> = w.processes.shown().iter().map(|r| r.item().memory).collect();
    assert!(m.windows(2).all(|m| m[0] <= m[1]));
    // the rows that are drawn say what the list says
    let seen = labels(&w.processes.view);
    assert!(w.processes.shown().iter().take(8).all(|r| seen.contains(&r.name())), "{seen:?}");
    // a menu is open: nothing moves, but the numbers go on
    w.processes.hold(30);
    let order = |w: &gui::Window| w.processes.shown().iter().map(|r| r.key()).take(40).collect::<Vec<_>>();
    let before = order(w);
    round(w);
    let after = order(w);
    let kept: Vec<_> = before.iter().filter(|k| after.contains(k)).collect();
    assert_eq!(kept, after.iter().filter(|k| before.contains(k)).collect::<Vec<_>>());
    w.processes.view.sort_by_column(columns.item(3).and_downcast_ref::<gtk::ColumnViewColumn>(), gtk::SortType::Descending);
}

fn searching(w: &Rc<gui::Window>, nap: &Child) {
    w.search.set_text(&format!("SLEEP 4321.{}", std::process::id()));
    assert!(until(2000, || w.processes.shown().len() == 1), "{}", w.processes.shown().len());
    assert_eq!(w.processes.shown()[0].item().pid as u32, nap.id());
    w.search.set_text(&nap.id().to_string());
    assert!(until(2000, || w.processes.shown().iter().any(|r| r.item().pid as u32 == nap.id())));
    // from the graphs it goes to where something can be found
    w.search.set_text("");
    w.pages.set_visible_child_name("performance");
    w.search.set_text("deaf");
    assert!(until(2000, || w.pages.visible_child_name().unwrap() == "processes" && !w.processes.shown().is_empty() && w.processes.shown().len() < 9));
    w.search.set_text("");
    let all = w.snapshot.borrow().processes.len();
    assert!(until(2000, || w.processes.shown().len() + 9 > all));
}

fn choose(w: &Rc<gui::Window>, page: &str, name: &str) -> String {
    w.pages.set_visible_child_name(page);
    let t = w.table().unwrap().clone();
    let i = t.shown().iter().position(|r| r.name() == name).unwrap_or_else(|| panic!("no {name}"));
    t.selection.set_selected(i as u32);
    settle(300);
    t.selected().unwrap().key()
}

fn details(w: &Rc<gui::Window>) {
    // the row stays chosen while the list moves
    let key = choose(w, "apps", "Deaf & Co");
    assert!(says(w, "Deaf & Co"));
    round(w);
    settle(50);
    assert_eq!(w.apps.selected().unwrap().key(), key);
    let d = w.details_of(&key).unwrap();
    settle(700);
    let l = labels(&d);
    assert!(l.iter().any(|l| l == "deaf") && l.iter().any(|l| l == "Processes") && l.iter().any(|l| l.contains(" · ")), "{l:?}");
    shot(&w.window, "details-app");
    // on to one of its processes
    let row = all(d.upcast_ref()).into_iter().filter_map(|x| x.downcast::<adw::ActionRow>().ok()).find(|r| r.title() == "deaf").unwrap();
    WidgetExt::activate(&row);
    row.emit_activate();
    settle(900);
    let l = labels(&d);
    assert!(l.iter().any(|l| l == "Command") && l.iter().any(|l| l.contains("bash") && l.contains("deaf")) && l.iter().any(|l| l == "Began"), "{l:?}");
    shot(&w.window, "details-process");
    round(w);
    d.force_close();
    settle(500);
}

fn ending(w: &Rc<gui::Window>, deaf: &mut Child, nap: &mut Child) {
    // no, then yes
    let key = format!("p:{}:", nap.id());
    let key = w.processes.shown().iter().map(|r| r.key()).find(|k| k.starts_with(&key)).unwrap();
    w.ask(&key, false);
    settle(500);
    assert!(says(w, "End “sleep”?"));
    shot(&w.window, "ask");
    press(w, "Cancel");
    settle(600);
    assert!(nap.try_wait().unwrap().is_none());
    w.ask(&key, false);
    settle(400);
    press(w, "End");
    let mut s = None;
    assert!((0..100).any(|_| {
        settle(30);
        s = nap.try_wait().unwrap();
        s.is_some()
    }));
    assert_eq!(s.unwrap().signal(), Some(15));
    assert!(until(3000, || says(w, "sleep was ended")), "{:?}", labels(&w.window));
    assert!(until(3000, || w.processes.item(&key).is_none()), "gone from the list");

    // one that does not listen
    let key = choose(w, "apps", "Deaf & Co");
    w.ask(&key, false);
    settle(400);
    press(w, "End");
    assert!(until(9000, || says(w, "Deaf & Co is still running")), "{:?}", labels(&w.window));
    assert!(deaf.try_wait().unwrap().is_none());
    shot(&w.window, "still-running");
    press(w, "Force Quit");
    assert!((0..100).any(|_| {
        settle(30);
        s = deaf.try_wait().unwrap();
        s.is_some()
    }));
    assert_eq!(s.unwrap().signal(), Some(9));
    assert!(until(4000, || w.apps.item(&key).is_none()));
    assert!(w.apps.selected().is_none());

    // never the system itself, and a warning before the desktop goes
    w.ask("g:kernel", true);
    settle(200);
    assert!(says(w, "cannot be ended"));
    assert!(!says(w, "Anything not saved"));
    if w.victim("g:desktop").is_some_and(|v| !v.all.is_empty()) {
        w.ask("g:desktop", false);
        settle(400);
        assert!(says(w, "You will probably be logged out"));
        press(w, "Cancel");
        settle(500);
    }
}

fn performance(w: &Rc<gui::Window>) {
    w.pages.set_visible_child_name("performance");
    settle(400);
    let cards = w.performance.cards.borrow();
    assert_eq!(cards.iter().take(2).map(|c| c.id.as_str()).collect::<Vec<_>>(), ["cpu", "memory"]);
    assert!(cards[0].value.label().ends_with('%') && cards[0].facts.label().contains("core"));
    assert!(cards[1].facts.label().contains(" of "));
    drop(cards);
    if std::env::var_os("SPLASH_SHOTS").is_some() {
        settle(15_000);
    }
    shot(&w.window, "performance");
    // what is taken out goes, and the rest stays
    let mut s = w.snapshot.borrow().clone();
    let n = w.performance.cards.borrow().len();
    s.gpus.push(splash_task_manager::read::Gpu { id: "card7".into(), name: "AMD Graphics".into(), load: 40.0, memory: Some((1 << 30, 8 << 30)), celsius: Some(50.0) });
    w.performance.update(&s);
    assert_eq!((w.performance.cards.borrow().len(), w.performance.cards.borrow()[2].id.as_str()), (n + 1, "card7"));
    settle(100);
    s.gpus.clear();
    w.performance.update(&s);
    assert_eq!(w.performance.cards.borrow().len(), n);
}

fn narrow(w: &Rc<gui::Window>) {
    w.window.set_default_size(380, 640);
    settle(500);
    shot(&w.window, "narrow-performance");
    w.pages.set_visible_child_name("apps");
    settle(500);
    round(w);
    settle(200);
    assert_eq!(w.apps.widget.vadjustment().value(), 0.0, "the first heading is there");
    shot(&w.window, "narrow-apps");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    w.window.set_default_size(860, 640);
    settle(500);
    shot(&w.window, "dark-apps");
    w.pages.set_visible_child_name("performance");
    shot(&w.window, "dark-performance");
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::Default);
}
