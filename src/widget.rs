//! The widget on the desktop. SplashShell shows it with data/live/main.rhai;
//! that script cannot read what the computer does, so the frames come from
//! here: a process of its own (`--widget-service`) that D-Bus starts when a
//! widget comes into view, and that ends when nobody asks for a frame any
//! more. How this works is in the developer manual, widgets.md.

use crate::apps::{self, Catalog, Group};
use crate::graph::round_top;
use crate::read::{Process, Reader, Snapshot};
use crate::table::{memory, percent, rate};
use gtk::cairo::{self, Context, ImageSurface};
use gtk::gdk::prelude::GdkCairoContextExt;
use gtk::{gdk_pixbuf, gio, gio::prelude::*, glib, pango};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const NAME: &str = "com.splashos.TaskManager.Renderer";
const OBJECT: &str = "/com/splashos/TaskManager/Renderer";
const INTERFACE: &str = r#"<node><interface name="com.splashos.Renderer1">
  <method name="Render">
    <arg type="a{sv}" name="request" direction="in"/>
    <arg type="h" name="pixels" direction="out"/>
    <arg type="a{sv}" name="about" direction="out"/>
  </method>
  <method name="Stop"><arg type="u" name="id" direction="in"/></method>
</interface></node>"#;

/// Seconds between two looks. The shell asks every second; it is there all
/// day, so it must cost next to nothing.
const EVERY: f64 = 2.0;
/// Nobody looks any more after this many seconds: the shell starts us again.
const IDLE: u32 = 30;
const POINTS: usize = 45;
const MAX_SIDE: i32 = 2048;
/// More widgets than fit on a desktop.
const MOST: usize = 32;

// ---- what is on it ---------------------------------------------------------

/// The last minute and a half of a number.
#[derive(Default)]
struct History(VecDeque<f64>);

impl History {
    /// `times`: how many looks this one stands for, after a pause.
    fn push(&mut self, v: f64, times: usize) {
        for _ in 0..times.min(POINTS) {
            self.0.push_back(v);
        }
        while self.0.len() > POINTS {
            self.0.pop_front();
        }
    }

    fn now(&self) -> f64 {
        self.0.back().copied().unwrap_or(0.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct App {
    key: String,
    name: String,
    icon: Option<String>,
    cpu: f64,
    memory: u64,
}

/// The apps, the busiest first. What one uses jumps up and down, so it is
/// evened out with what it was: else they would change places all the time.
fn busiest(groups: &[Group], all: &[Process], before: &[App]) -> Vec<App> {
    let before: HashMap<&str, f64> = before.iter().map(|a| (a.key.as_str(), a.cpu)).collect();
    let mut list: Vec<App> = groups
        .iter()
        .map(|g| {
            let parts = || g.members.iter().map(|i| &all[*i]);
            let cpu = parts().map(|p| p.cpu).sum::<f64>().min(100.0);
            App {
                key: g.key.clone(),
                name: g.name.clone(),
                icon: g.icon.clone(),
                cpu: before.get(g.key.as_str()).map_or(cpu, |was| was * 0.6 + cpu * 0.4),
                memory: parts().map(|p| p.memory).sum(),
            }
        })
        .collect();
    // what shows the same is ordered by memory
    let shown = |a: &App| (a.cpu * 10.0).round() as i64;
    list.sort_by(|a, b| shown(b).cmp(&shown(a)).then(b.memory.cmp(&a.memory)).then(a.key.cmp(&b.key)));
    list
}

#[derive(Default)]
struct View {
    cpu: History,
    memory: History,
    net: History,
    disk: History,
    apps: Vec<App>,
}

impl View {
    fn add(&mut self, s: &Snapshot, groups: &[Group], times: usize) {
        self.cpu.push(s.cpu.load, times);
        self.memory.push(if s.memory.total == 0 { 0.0 } else { 100.0 * s.memory.used as f64 / s.memory.total as f64 }, times);
        self.net.push(s.nets.iter().map(|n| n.down + n.up).sum(), times);
        self.disk.push(s.disks.iter().map(|d| d.read + d.written).sum(), times);
        self.apps = busiest(groups, &s.processes, &self.apps);
    }
}

// ---- drawing ---------------------------------------------------------------

type Color = (f64, f64, f64);
const WHITE: Color = (1.0, 1.0, 1.0);
// the colors of the app's graphs, lighter: this is always dark
const CPU: Color = (0.40, 0.66, 1.0);
const MEMORY: Color = (0.79, 0.58, 0.96);
const NET: Color = (1.0, 0.62, 0.31);
const DISK: Color = (0.36, 0.84, 0.56);

#[derive(Clone, Copy)]
struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn paint(cr: &Context, c: Color, alpha: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, alpha);
}

fn rounded(cr: &Context, a: Area, r: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(a.x + a.w - r, a.y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(a.x + a.w - r, a.y + a.h - r, r, 0.0, FRAC_PI_2);
    cr.arc(a.x + r, a.y + a.h - r, r, FRAC_PI_2, PI);
    cr.arc(a.x + r, a.y + r, r, PI, -FRAC_PI_2);
    cr.close_path();
}

/// One line of text in `width`, its middle at `y`; gives how wide it became.
fn text(cr: &Context, t: &str, font: &str, size: f64, (x, y): (f64, f64), width: f64, right: bool) -> f64 {
    let layout = pangocairo::functions::create_layout(cr);
    let mut f = pango::FontDescription::from_string(font);
    f.set_absolute_size(size * pango::SCALE as f64);
    layout.set_font_description(Some(&f));
    layout.set_text(t);
    layout.set_single_paragraph_mode(true);
    layout.set_width((width * pango::SCALE as f64) as i32);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    let (_, l) = layout.extents();
    let unit = pango::SCALE as f64;
    let (w, h) = (l.width() as f64 / unit, l.height() as f64 / unit);
    let left = if right { x + width - w } else { x };
    cr.move_to(left - l.x() as f64 / unit, y - h / 2.0);
    pangocairo::functions::show_layout(cr, &layout);
    w
}

/// A name, its value and the last minute and a half.
fn part(cr: &Context, a: Area, name: &str, value: &str, color: Color, h: &History, top: f64) -> Result<(), cairo::Error> {
    paint(cr, WHITE, 1.0);
    let used = text(cr, value, "Cantarell Heavy", 14.0, (a.x, a.y + 7.0), a.w, true);
    paint(cr, WHITE, 0.72);
    text(cr, name, "Cantarell", 12.5, (a.x, a.y + 7.0), a.w - used - 6.0, false);
    let g = Area { y: a.y + 19.0, h: a.h - 19.0, ..a };
    cr.save()?;
    rounded(cr, g, 7.0);
    cr.clip();
    paint(cr, WHITE, 0.07);
    cr.paint()?;
    let step = g.w / (POINTS - 1) as f64;
    let first = g.x + g.w - (h.0.len().max(1) - 1) as f64 * step;
    let line = || {
        for (i, v) in h.0.iter().enumerate() {
            cr.line_to(first + i as f64 * step, g.y + 2.0 + (g.h - 3.0) * (1.0 - (v / top).clamp(0.0, 1.0)));
        }
    };
    if h.0.len() > 1 {
        line();
        cr.line_to(g.x + g.w, g.y + g.h);
        cr.line_to(first, g.y + g.h);
        cr.close_path();
        let fill = cairo::LinearGradient::new(0.0, g.y, 0.0, g.y + g.h);
        fill.add_color_stop_rgba(0.0, color.0, color.1, color.2, 0.5);
        fill.add_color_stop_rgba(1.0, color.0, color.1, color.2, 0.12);
        cr.set_source(&fill)?;
        cr.fill()?;
        cr.set_line_width(1.8);
        cr.set_line_join(cairo::LineJoin::Round);
        paint(cr, color, 1.0);
        line();
        cr.stroke()?;
    }
    cr.restore()
}

/// Pictures of apps, read once for each size.
#[derive(Default)]
struct Icons(RefCell<HashMap<(String, i32), Option<gdk_pixbuf::Pixbuf>>>);

impl Icons {
    fn get(&self, name: &str, pixels: i32) -> Option<gdk_pixbuf::Pixbuf> {
        let mut all = self.0.borrow_mut();
        // apps come and go for days
        if all.len() > 200 {
            all.clear();
        }
        all.entry((name.to_string(), pixels)).or_insert_with(|| gdk_pixbuf::Pixbuf::from_file_at_scale(icon_file(name)?, pixels, pixels, true).ok()).clone()
    }
}

/// Where the picture of an icon is. GTK's own way needs a screen.
fn icon_file(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return path.exists().then(|| path.to_path_buf());
    }
    if name.contains('/') {
        return None;
    }
    let mut data = vec![glib::user_data_dir()];
    data.extend(glib::system_data_dirs());
    let mut folders = Vec::new();
    for d in &data {
        folders.extend(["apps", "places", "devices", "categories"].map(|k| d.join("icons/SplashIcons").join(k).join("scalable")));
    }
    for d in &data {
        folders.extend(["scalable", "256x256", "128x128", "512x512", "64x64", "48x48"].map(|s| d.join("icons/hicolor").join(s).join("apps")));
        folders.push(d.join("pixmaps"));
    }
    folders.iter().flat_map(|f| ["svg", "png"].map(|e| f.join(format!("{name}.{e}")))).find(|p| p.exists())
}

fn icon(cr: &Context, a: &App, icons: &Icons, (x, y): (f64, f64), size: f64, scale: f64) -> Result<(), cairo::Error> {
    if let Some(p) = a.icon.as_deref().and_then(|n| icons.get(n, (size * scale).ceil() as i32)) {
        cr.save()?;
        cr.translate(x, y);
        cr.scale(size / p.width().max(p.height()) as f64, size / p.width().max(p.height()) as f64);
        cr.set_source_pixbuf(&p, 0.0, 0.0);
        cr.paint()?;
        return cr.restore();
    }
    // a program without one: its first letter
    paint(cr, WHITE, 0.16);
    rounded(cr, Area { x: x + 1.0, y: y + 1.0, w: size - 2.0, h: size - 2.0 }, size * 0.26);
    cr.fill()?;
    let letter: String = a.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
    paint(cr, WHITE, 0.85);
    let layout = pangocairo::functions::create_layout(cr);
    let mut f = pango::FontDescription::from_string("Cantarell Bold");
    f.set_absolute_size(size * 0.5 * pango::SCALE as f64);
    layout.set_font_description(Some(&f));
    layout.set_text(&letter);
    let (w, h) = layout.pixel_size();
    cr.move_to(x + (size - w as f64) / 2.0, y + (size - h as f64) / 2.0);
    pangocairo::functions::show_layout(cr, &layout);
    Ok(())
}

/// The busiest apps, each in a row; `wide` also has their memory.
fn list(cr: &Context, a: Area, rows: usize, wide: bool, apps: &[App], icons: &Icons, scale: f64) -> Result<(), cairo::Error> {
    let row = a.h / rows as f64;
    for (i, app) in apps.iter().take(rows).enumerate() {
        let middle = a.y + row * (i as f64 + 0.5);
        icon(cr, app, icons, (a.x, middle - 11.0), 22.0, scale)?;
        let (cpu, mem) = (44.0, if wide { 72.0 } else { 0.0 });
        paint(cr, WHITE, 0.95);
        text(cr, &app.name, "Cantarell", 13.0, (a.x + 30.0, middle), a.w - 30.0 - cpu - mem, false);
        if wide {
            paint(cr, WHITE, 0.72);
            text(cr, &memory(app.memory), "Cantarell", 12.5, (a.x + a.w - cpu - mem, middle), mem, true);
        }
        paint(cr, WHITE, if app.cpu < 0.05 { 0.5 } else { 1.0 });
        text(cr, &percent(app.cpu), "Cantarell Bold", 12.5, (a.x + a.w - cpu, middle), cpu, true);
    }
    Ok(())
}

/// What the sizes are drawn for: the same as in SplashShell.
fn size_of(name: &str) -> Option<(f64, f64)> {
    match name {
        "small" => Some((160.0, 160.0)),
        "medium" => Some((336.0, 160.0)),
        "large" => Some((336.0, 336.0)),
        _ => None,
    }
}

fn draw(cr: &Context, size: &str, (width, height): (i32, i32), v: &View, icons: &Icons) -> Result<(), cairo::Error> {
    let (w, h) = size_of(size).unwrap_or((160.0, 160.0));
    let (sx, sy) = (width as f64 / w, height as f64 / h);
    cr.scale(sx, sy);
    let back = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    // as the clock's
    back.add_color_stop_rgb(0.0, 0.133, 0.188, 0.310);
    back.add_color_stop_rgb(1.0, 0.051, 0.078, 0.141);
    cr.set_source(&back)?;
    cr.paint()?;
    let cpu = |a| part(cr, a, "Processor", &percent(v.cpu.now()), CPU, &v.cpu, 100.0);
    let memory = |a| part(cr, a, "Memory", &percent(v.memory.now()), MEMORY, &v.memory, 100.0);
    let left = |y, h| Area { x: 16.0, y, w: if size == "large" { 145.0 } else { 128.0 }, h };
    let right = |y, h| Area { x: 175.0, y, w: 145.0, h };
    if size != "large" {
        cpu(left(15.0, 59.0))?;
        memory(left(86.0, 59.0))?;
        if size == "medium" {
            list(cr, Area { x: 164.0, y: 14.0, w: 156.0, h: 132.0 }, 4, false, &v.apps, icons, sx)?;
        }
        return Ok(());
    }
    cpu(left(16.0, 74.0))?;
    memory(right(16.0, 74.0))?;
    let speed = |a, name, color, h: &History| part(cr, a, name, &rate(h.now()), color, h, round_top(h.0.iter().copied().fold(0.0, f64::max), 100_000.0));
    speed(left(102.0, 58.0), "Network", NET, &v.net)?;
    speed(right(102.0, 58.0), "Disk", DISK, &v.disk)?;
    list(cr, Area { x: 16.0, y: 171.0, w: 304.0, h: 152.0 }, 5, true, &v.apps, icons, sx)
}

/// The pixels as the shell wants them, and the bytes from one row to the next.
fn frame(size: &str, width: i32, height: i32, v: &View, icons: &Icons) -> Result<(Vec<u8>, i32), String> {
    let wrong = |e: cairo::Error| e.to_string();
    let mut s = ImageSurface::create(cairo::Format::ARgb32, width, height).map_err(wrong)?;
    draw(&Context::new(&s).map_err(wrong)?, size, (width, height), v, icons).map_err(wrong)?;
    let stride = s.stride();
    let pixels = s.data().map_err(|e| e.to_string())?.to_vec();
    Ok((pixels, stride))
}

// ---- the service -----------------------------------------------------------

/// Of one widget: a file in memory that the shell reads from.
struct Buffer {
    file: File,
    size: (i32, i32),
}

struct Service {
    reader: Reader,
    last: Option<Instant>,
    view: View,
    icons: Icons,
    catalog: Arc<Catalog>,
    buffers: HashMap<u32, Buffer>,
    /// only the small one was asked for: the processes are not looked at
    apps: bool,
}

impl Service {
    fn new() -> Service {
        Service { reader: Reader::new("/"), last: None, view: View::default(), icons: Icons::default(), catalog: crate::gui::installed(), buffers: HashMap::new(), apps: false }
    }

    fn look(&mut self) {
        let passed = self.last.map(|t| t.elapsed().as_secs_f64());
        if passed.is_some_and(|p| p < EVERY - 0.3) {
            return;
        }
        if passed.is_none() {
            // it only counts from one look to the next
            self.reader.read_some(self.apps);
            std::thread::sleep(Duration::from_millis(250));
        }
        let s = self.reader.read_some(self.apps);
        // SAFETY: only asks
        let groups = if self.apps { apps::group(&s.processes, &self.catalog, unsafe { libc::getuid() }) } else { Vec::new() };
        // after a pause this is what it was on average
        self.view.add(&s, &groups, passed.map_or(1, |p| (p / EVERY).round().max(1.0) as usize));
        self.last = Some(Instant::now());
    }

    fn render(&mut self, request: &glib::Variant) -> Result<(OwnedFd, i32), String> {
        let r = glib::VariantDict::new(Some(&request.child_value(0)));
        let number = |k: &str| r.lookup::<i32>(k).ok().flatten().map(|v| v.clamp(1, MAX_SIDE)).ok_or(format!("no {k}"));
        let (width, height) = (number("width")?, number("height")?);
        let id = r.lookup::<u32>("id").ok().flatten().ok_or("no id")?;
        let size = r.lookup::<String>("size").ok().flatten().filter(|s| size_of(s).is_some()).ok_or("no such size")?;
        if size != "small" && !self.apps {
            self.apps = true;
            self.last = None;
        }
        self.look();
        let (pixels, stride) = frame(&size, width, height, &self.view, &self.icons)?;
        if self.buffers.len() >= MOST && !self.buffers.contains_key(&id) {
            return Err("too many widgets".into());
        }
        let wrong = |e: std::io::Error| e.to_string();
        if self.buffers.get(&id).is_none_or(|b| b.size != (width, height)) {
            self.buffers.insert(id, Buffer { file: memory_file(pixels.len() as u64).map_err(wrong)?, size: (width, height) });
        }
        let file = &self.buffers[&id].file;
        file.write_all_at(&pixels, 0).map_err(wrong)?;
        Ok((file.try_clone().map_err(wrong)?.into(), stride))
    }
}

fn memory_file(size: u64) -> std::io::Result<File> {
    // SAFETY: a name that ends with 0; the number is ours alone after it
    let fd = unsafe { libc::memfd_create(c"task-manager-widget".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.set_len(size)?;
    Ok(file)
}

/// Draws the widgets for as long as somebody asks for them.
pub fn serve() -> glib::ExitCode {
    let main = glib::MainLoop::new(None, false);
    let service = Rc::new(RefCell::new(Service::new()));
    let monitor = gio::AppInfoMonitor::get();
    let s = service.clone();
    monitor.connect_changed(move |_| s.borrow_mut().catalog = crate::gui::installed());

    let idle: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let wait = {
        let main = main.clone();
        move || {
            if let Some(old) = idle.take() {
                old.remove();
            }
            let (main, slot) = (main.clone(), idle.clone());
            idle.replace(Some(glib::timeout_add_seconds_local_once(IDLE, move || {
                slot.take();
                main.quit();
            })));
        }
    };
    wait();
    let info = gio::DBusNodeInfo::for_xml(INTERFACE).ok().and_then(|n| n.lookup_interface("com.splashos.Renderer1")).expect("our own interface");
    let failed = Rc::new(std::cell::Cell::new(false));
    let (lost, quit) = (failed.clone(), main.clone());
    let owner = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |bus, _| {
            let (service, wait) = (service.clone(), wait.clone());
            let done = bus.register_object(OBJECT, &info).method_call(move |_, _, _, _, method, args, call| {
                wait();
                if method != "Render" {
                    if let Some((id,)) = args.get::<(u32,)>() {
                        service.borrow_mut().buffers.remove(&id);
                    }
                    return call.return_value(None);
                }
                match service.borrow_mut().render(&args) {
                    Ok((fd, stride)) => {
                        let about = glib::VariantDict::new(None);
                        about.insert("stride", stride);
                        let reply = glib::Variant::tuple_from_iter([glib::variant::Handle(0).to_variant(), about.end()]);
                        call.return_value_with_unix_fd_list(Some(&reply), Some(&gio::UnixFDList::from_array([fd])));
                    }
                    Err(e) => call.return_dbus_error("com.splashos.Renderer1.Failed", &e),
                }
            });
            if let Err(e) = done.build() {
                eprintln!("splash-task-manager: widget: {e}");
            }
        },
        |_, _| {},
        move |_, _| {
            lost.set(true);
            quit.quit();
        },
    );
    main.run();
    gio::bus_unown_name(owner);
    if failed.get() { glib::ExitCode::FAILURE } else { glib::ExitCode::SUCCESS }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::Kind;
    use gtk::gdk::prelude::TextureExt;

    fn group(key: &str, members: &[usize]) -> Group {
        Group { key: key.into(), name: key.into(), icon: None, kind: Kind::App, members: members.to_vec(), session: false }
    }

    fn process(cpu: f64, memory: u64) -> Process {
        Process { cpu, memory, ..Default::default() }
    }

    #[test]
    fn the_busiest_first() {
        let all = [process(1.0, 10), process(2.0, 10), process(2.5, 5), process(0.0, 90), process(0.01, 50)];
        let groups = [group("two", &[0, 1]), group("one", &[2]), group("idle", &[4]), group("large", &[3])];
        let keys = |l: &[App]| l.iter().map(|a| a.key.clone()).collect::<Vec<_>>();
        let first = busiest(&groups, &all, &[]);
        assert_eq!(keys(&first), ["two", "one", "large", "idle"]);
        assert_eq!((first[0].cpu, first[0].memory), (3.0, 20));
        // one busy moment does not turn it all over, more of it does
        let mut all = all;
        all[2].cpu = 3.8;
        let mut now = busiest(&groups, &all, &first);
        assert!((now.iter().find(|a| a.key == "one").unwrap().cpu - 3.02).abs() < 1e-9);
        for _ in 0..5 {
            now = busiest(&groups, &all, &now);
        }
        assert_eq!(keys(&now)[0], "one");
    }

    #[test]
    fn a_pause_is_filled() {
        let mut h = History::default();
        h.push(10.0, 1);
        h.push(50.0, 3);
        assert_eq!(h.0, [10.0, 50.0, 50.0, 50.0]);
        h.push(20.0, 1_000_000);
        assert_eq!((h.0.len(), h.now()), (POINTS, 20.0));
    }

    /// Text and graphs stay off the edge in every size. SPLASH_SHOTS=<dir> keeps the pictures.
    #[test]
    fn every_size() {
        let mut v = View::default();
        let app = |name: &str, icon: Option<&str>, cpu, memory: u64| App { key: name.into(), name: name.into(), icon: icon.map(Into::into), cpu, memory: memory << 20 };
        v.apps = vec![
            app("Surf", Some("com.splashos.Surf"), 100.0, 21_400),
            app("A program with a very long name", None, 9.94, 1023),
            app("SplashOS Desktop", Some("computer"), 3.1, 412),
            app("Files", Some("com.splashos.Files"), 0.4, 96),
            app("pipewire", None, 0.0, 12),
        ];
        for i in 0..POINTS {
            let x = i as f64 / 5.0;
            v.cpu.push(45.0 + 40.0 * x.sin(), 1);
            v.memory.push(62.0 + 3.0 * (x / 2.0).cos(), 1);
            v.net.push(4e6 * (1.0 + (x * 1.7).sin()), 1);
            v.disk.push(if i % 9 < 3 { 9.9e8 } else { 0.0 }, 1);
        }
        for (name, view) in [("full", &v), ("empty", &View::default())] {
            for size in ["small", "medium", "large"] {
                let (w, h) = size_of(size).unwrap();
                let (w, h) = (w as i32 * 2, h as i32 * 2);
                let (pixels, stride) = frame(size, w, h, view, &Icons::default()).unwrap();
                let at = |x: i32, y: i32| &pixels[(y * stride + x * 4) as usize..][..4];
                for y in 0..h {
                    for x in (0..26).chain(w - 26..w) {
                        // the background is the same all along a row
                        assert!(at(x, y).iter().zip(at(1, y)).all(|(a, b)| a.abs_diff(*b) < 3), "{name} {size} {x},{y}");
                        assert_eq!(at(x, y)[3], 255);
                    }
                }
                if let Some(dir) = std::env::var_os("SPLASH_SHOTS") {
                    let t = gtk::gdk::MemoryTexture::new(w, h, gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from(&pixels), stride as usize);
                    t.save_to_png(Path::new(&dir).join(format!("widget-{size}-{name}.png"))).unwrap();
                }
            }
        }
    }
}
