//! A list that stays sorted while its numbers change.

use crate::apps::Kind;
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// What is in a row now.
#[derive(Clone, Debug)]
pub struct Item {
    pub key: String,
    pub name: String,
    pub detail: String,
    pub icon: Option<gio::Icon>,
    pub kind: Kind,
    pub pid: i32,
    pub user: String,
    pub cpu: f64,
    pub memory: u64,
    pub disk: Option<f64>,
    /// also searched
    pub words: String,
}

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Row)]
    pub struct Row {
        #[property(get, set)]
        pub key: RefCell<String>,
        #[property(get, set)]
        pub name: RefCell<String>,
        /// the name, and the small text after it, as markup
        #[property(get, set)]
        pub title: RefCell<String>,
        #[property(get, set, nullable)]
        pub icon: RefCell<Option<gio::Icon>>,
        #[property(get, set)]
        pub user: RefCell<String>,
        #[property(get, set)]
        pub pid_text: RefCell<String>,
        #[property(get, set)]
        pub cpu_text: RefCell<String>,
        #[property(get, set)]
        pub memory_text: RefCell<String>,
        #[property(get, set)]
        pub disk_text: RefCell<String>,
        #[property(get, set)]
        pub cpu_look: RefCell<Vec<String>>,
        pub item: RefCell<Option<Item>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "SplashTaskRow";
        type Type = super::Row;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Row {}
}

glib::wrapper! {
    pub struct Row(ObjectSubclass<imp::Row>);
}

pub fn percent(v: f64) -> String {
    if v < 0.05 { "0%".into() } else if v < 9.95 { format!("{v:.1}%") } else { format!("{v:.0}%") }
}

/// Memory is sold in steps of 1024.
pub fn memory(b: u64) -> String {
    let mb = b as f64 / 1_048_576.0;
    if mb < 1.0 && b > 0 { "< 1 MB".into() } else if mb < 999.5 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1024.0) }
}

pub fn rate(v: f64) -> String {
    let kb = v / 1000.0;
    if kb < 1.0 { "0 KB/s".into() } else if kb < 999.5 { format!("{kb:.0} KB/s") } else if kb < 999_500.0 { format!("{:.1} MB/s", kb / 1000.0) } else { format!("{:.1} GB/s", kb / 1e6) }
}

impl Item {
    pub fn disk_text(&self) -> String {
        self.disk.filter(|d| *d >= 1000.0).map(rate).unwrap_or_default()
    }
}

/// A place in the list, not the thing that is in it: when the order changes
/// the places stay and get another content. The list would scroll along with
/// what moves, and make its rows again, every second.
impl Row {
    fn new(item: Item) -> Row {
        let r: Row = glib::Object::new();
        r.put(item);
        r
    }

    /// Only tells about what is different: most of a long list is not.
    fn put(&self, item: Item) {
        let look = if item.cpu >= 25.0 { "busy" } else if item.cpu >= 5.0 { "active" } else if item.cpu < 0.05 { "idle" } else { "some" };
        let set = |now: String, old: String, f: &dyn Fn(&Row, String)| if now != old { f(self, now) };
        let name = glib::markup_escape_text(&item.name);
        let title = if item.detail.is_empty() { name.to_string() } else { format!("{name}  <span size=\"small\" alpha=\"60%\">{}</span>", glib::markup_escape_text(&item.detail)) };
        set(title, self.title(), &|r, v| r.set_title(v));
        set(item.name.clone(), self.name(), &|r, v| r.set_name(v));
        set(item.key.clone(), self.key(), &|r, v| r.set_key(v));
        set(item.user.clone(), self.user(), &|r, v| r.set_user(v));
        set(item.pid.to_string(), self.pid_text(), &|r, v| r.set_pid_text(v));
        set(percent(item.cpu), self.cpu_text(), &|r, v| r.set_cpu_text(v));
        set(memory(item.memory), self.memory_text(), &|r, v| r.set_memory_text(v));
        set(item.disk_text(), self.disk_text(), &|r, v| r.set_disk_text(v));
        if self.icon() != item.icon {
            self.set_icon(item.icon.clone());
        }
        if self.cpu_look().first().map(String::as_str) != Some(look) {
            self.set_cpu_look(vec![look.to_string(), "numeric".into()]);
        }
        self.imp().item.replace(Some(item));
    }

    pub fn item(&self) -> Item {
        self.imp().item.borrow().clone().expect("a row is made with an item")
    }

    fn kind(&self) -> Kind {
        self.imp().item.borrow().as_ref().map_or(Kind::System, |i| i.kind)
    }
}

pub struct Table {
    pub widget: gtk::ScrolledWindow,
    pub view: gtk::ColumnView,
    pub selection: gtk::SingleSelection,
    /// the places, from the top
    store: gio::ListStore,
    sections: Option<gtk::CustomSorter>,
    /// everything, also what is not found
    items: RefCell<HashMap<String, Item>>,
    order: RefCell<Vec<String>>,
    words: RefCell<String>,
    columns: Vec<(gtk::ColumnViewColumn, Compare)>,
    chosen: RefCell<Option<String>>,
    filling: Cell<bool>,
    changed: RefCell<Vec<Box<dyn Fn()>>>,
    /// the order is left alone until then: somebody is about to click
    still: Rc<Cell<Option<Instant>>>,
}

type Compare = fn(&Item, &Item) -> std::cmp::Ordering;

fn text(property: &'static str, title: &str, right: bool, wide: bool, compare: Compare) -> (gtk::ColumnViewColumn, Compare) {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::builder().xalign(if right { 1.0 } else { 0.0 }).ellipsize(gtk::pango::EllipsizeMode::End).build();
        if right {
            label.add_css_class("numeric");
        }
        let row = item.property_expression("item");
        row.chain_property::<Row>(property).bind(&label, "label", gtk::Widget::NONE);
        if property == "cpu-text" {
            row.chain_property::<Row>("cpu-look").bind(&label, "css-classes", gtk::Widget::NONE);
        }
        // finds the row under the pointer again
        row.chain_property::<Row>("key").bind(&label, "name", gtk::Widget::NONE);
        item.set_child(Some(&label));
    });
    column(title, factory, wide, compare)
}

fn column(title: &str, factory: gtk::SignalListItemFactory, wide: bool, compare: Compare) -> (gtk::ColumnViewColumn, Compare) {
    // it only tells which column was clicked: the sorting is done in fill()
    let sorter = gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal);
    let c = gtk::ColumnViewColumn::builder().title(title).factory(&factory).sorter(&sorter).expand(wide).build();
    (c, compare)
}

fn by_name(a: &Item, b: &Item) -> std::cmp::Ordering {
    a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid))
}

impl Table {
    /// `apps`: with a heading for each kind; else every process, with its number and user.
    pub fn new(apps: bool) -> Rc<Table> {
        let store = gio::ListStore::new::<Row>();
        let view = gtk::ColumnView::builder().css_classes(["tasks"]).show_column_separators(false).show_row_separators(false).build();
        let mut columns = vec![name_column()];
        if !apps {
            columns.push(text("pid-text", "ID", true, false, |a, b| a.pid.cmp(&b.pid)));
            columns.push(text("user", "User", false, false, |a, b| a.user.cmp(&b.user).then_with(|| by_name(a, b))));
        }
        let busy = columns.len();
        columns.push(text("cpu-text", "Processor", true, false, |a, b| a.cpu.total_cmp(&b.cpu).then_with(|| by_name(b, a))));
        columns.push(text("memory-text", "Memory", true, false, |a, b| a.memory.cmp(&b.memory).then_with(|| by_name(b, a))));
        columns.push(text("disk-text", "Disk", true, false, |a, b| a.disk.unwrap_or(0.0).total_cmp(&b.disk.unwrap_or(0.0)).then_with(|| by_name(b, a))));
        for (i, (c, _)) in columns.iter().enumerate() {
            if i > 0 {
                c.set_fixed_width(if i >= busy { 112 } else if i == 1 { 90 } else { 110 });
            }
            view.append_column(c);
        }
        let sections = apps.then(|| gtk::CustomSorter::new(|a, b| a.downcast_ref::<Row>().unwrap().kind().cmp(&b.downcast_ref::<Row>().unwrap().kind()).into()));
        let model: gio::ListModel = match &sections {
            Some(s) => {
                view.set_header_factory(Some(&headings()));
                let m = gtk::SortListModel::new(Some(store.clone()), None::<gtk::Sorter>);
                m.set_section_sorter(Some(s));
                m.upcast()
            }
            None => store.clone().upcast(),
        };
        let selection = gtk::SingleSelection::builder().model(&model).autoselect(false).can_unselect(true).build();
        view.set_model(Some(&selection));
        view.sort_by_column(Some(&columns[busy].0), gtk::SortType::Descending);
        let widget = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hscrollbar_policy(gtk::PolicyType::Automatic).build();

        let still: Rc<Cell<Option<Instant>>> = Rc::default();
        let motion = gtk::EventControllerMotion::new();
        let (s, at) = (still.clone(), Cell::new((0.0, 0.0)));
        motion.connect_motion(move |_, x, y| {
            // GTK also tells it when the list moves under the pointer
            if at.replace((x, y)) != (x, y) {
                s.set(Some(Instant::now() + Duration::from_millis(2500)));
            }
        });
        widget.add_controller(motion);
        let s = still.clone();
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        wheel.connect_scroll(move |_, _, _| {
            s.set(Some(Instant::now() + Duration::from_millis(2500)));
            glib::Propagation::Proceed
        });
        widget.add_controller(wheel);
        right_titles(&view, if apps { 1 } else { 3 }, !apps);
        let t = Rc::new(Table {
            widget,
            view,
            selection,
            store,
            sections,
            items: RefCell::default(),
            order: RefCell::default(),
            words: RefCell::default(),
            columns,
            chosen: RefCell::default(),
            filling: Cell::new(false),
            changed: RefCell::default(),
            still,
        });
        let me = Rc::downgrade(&t);
        t.selection.connect_selected_notify(move |s| {
            if let Some(t) = me.upgrade().filter(|t| !t.filling.get()) {
                t.choose(s.selected_item().and_downcast::<Row>().map(|r| r.key()));
            }
        });
        let me = Rc::downgrade(&t);
        if let Some(s) = t.view.sorter() {
            s.connect_changed(move |_, _| {
                if let Some(t) = me.upgrade() {
                    t.still.set(None);
                    t.fill();
                }
            });
        }
        // the arrows go on from what is chosen, also when that moved
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = Rc::downgrade(&t);
        keys.connect_key_pressed(move |_, key, _, _| {
            if let (Some(t), true) = (me.upgrade(), matches!(key, gtk::gdk::Key::Up | gtk::gdk::Key::Down)) {
                t.hold(3);
                let i = t.selection.selected();
                if i != gtk::INVALID_LIST_POSITION && t.view.focus_child().is_some_and(|c| c.css_name() == "listview") {
                    t.view.scroll_to(i, None, gtk::ListScrollFlags::FOCUS, None);
                }
            }
            glib::Propagation::Proceed
        });
        t.view.add_controller(keys);
        t
    }

    /// Something else was chosen, or what was chosen is gone.
    pub fn connect_chosen(&self, f: impl Fn() + 'static) {
        self.changed.borrow_mut().push(Box::new(f));
    }

    fn choose(&self, key: Option<String>) {
        if self.chosen.replace(key.clone()) != key {
            self.changed.borrow().iter().for_each(|f| f());
        }
    }

    pub fn update(&self, items: Vec<Item>) {
        self.items.replace(items.into_iter().map(|i| (i.key.clone(), i)).collect());
        self.fill();
    }

    pub fn search(&self, words: &str) {
        self.words.replace(words.to_lowercase());
        self.fill();
    }

    /// Puts everything that is searched for in the places, in order.
    fn fill(&self) {
        let items = self.items.borrow();
        let words = self.words.borrow();
        let mut found: Vec<&Item> = items.values().filter(|i| words.split_whitespace().all(|w| i.words.contains(w))).collect();
        let sorter = self.view.sorter().and_downcast::<gtk::ColumnViewSorter>();
        let column = sorter.as_ref().and_then(|s| s.primary_sort_column());
        let down = sorter.is_some_and(|s| s.primary_sort_order() == gtk::SortType::Descending);
        let compare = self.columns.iter().find(|c| Some(&c.0) == column.as_ref()).map_or(by_name as Compare, |c| c.1);
        let was: HashMap<String, usize> = if self.still.get().is_some_and(|t| t > Instant::now()) { self.order.borrow().iter().cloned().enumerate().map(|(i, k)| (k, i)).collect() } else { HashMap::new() };
        let place = |i: &Item| was.get(&i.key).copied().unwrap_or(usize::MAX);
        let apps = self.sections.is_some();
        found.sort_by(|a, b| {
            let kinds = if apps { a.kind.cmp(&b.kind) } else { std::cmp::Ordering::Equal };
            let c = compare(a, b);
            kinds.then(place(a).cmp(&place(b))).then(if down { c.reverse() } else { c }).then(a.key.cmp(&b.key))
        });
        self.order.replace(found.iter().map(|i| i.key.clone()).collect());

        self.filling.set(true);
        let (old, new) = (self.store.n_items() as usize, found.len());
        for (i, item) in found.iter().take(old).enumerate() {
            self.store.item(i as u32).and_downcast::<Row>().unwrap().put((*item).clone());
        }
        if new > old {
            let more: Vec<Row> = found[old..].iter().map(|i| Row::new((*i).clone())).collect();
            self.store.extend_from_slice(&more);
        } else if new < old {
            self.store.splice(new as u32, (old - new) as u32, &[] as &[Row]);
        }
        if let Some(s) = &self.sections {
            s.changed(gtk::SorterChange::Different);
        }
        let key = self.chosen.borrow().clone();
        let at = key.as_ref().and_then(|k| found.iter().position(|i| i.key == *k));
        self.selection.set_selected(at.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        self.filling.set(false);
        drop((words, items));
        // a list that was not on the screen begins under its first heading
        let top = self.widget.vadjustment();
        if self.sections.is_some() && was.is_empty() && top.value() > 0.0 && top.value() < 45.0 {
            top.set_value(0.0);
        }
        if at.is_none() {
            self.choose(None);
        }
    }

    pub fn hold(&self, seconds: u64) {
        self.still.set(Some(Instant::now() + Duration::from_secs(seconds)));
    }

    pub fn selected(&self) -> Option<Row> {
        self.selection.selected_item().and_downcast()
    }

    pub fn item(&self, key: &str) -> Option<Item> {
        self.items.borrow().get(key).cloned()
    }

    /// For a narrow window: only the name, the processor and memory.
    pub fn narrow(&self, b: &adw::Breakpoint) {
        let n = self.columns.len();
        for (i, (c, _)) in self.columns.iter().enumerate().skip(1) {
            if i == n - 3 || i == n - 2 {
                b.add_setter(c, "fixed-width", Some(&86.to_value()));
            } else {
                b.add_setter(c, "visible", Some(&false.to_value()));
            }
        }
    }

    /// The rows as they are on the screen.
    pub fn shown(&self) -> Vec<Row> {
        self.selection.iter::<glib::Object>().flatten().filter_map(|o| o.downcast().ok()).collect()
    }

    /// Selects the row at a place in the list.
    pub fn select_at(&self, x: f64, y: f64) -> Option<Row> {
        let mut at = self.view.pick(x, y, gtk::PickFlags::DEFAULT)?;
        while at.css_name() != "row" {
            at = at.parent()?;
        }
        // any of its cells knows
        let mut look = vec![at];
        let key = loop {
            let w = look.pop()?;
            let name = w.widget_name();
            if self.items.borrow().contains_key(name.as_str()) {
                break name;
            }
            let mut c = w.first_child();
            while let Some(w) = c {
                c = w.next_sibling();
                look.push(w);
            }
        };
        let i = self.shown().iter().position(|r| r.key() == key.as_str())?;
        self.selection.set_selected(i as u32);
        self.selected()
    }
}

/// The titles above numbers are where the numbers are.
fn right_titles(view: &gtk::ColumnView, first: usize, id: bool) {
    let mut at = view.first_child().and_then(|h| h.first_child());
    let mut i = 0;
    while let Some(b) = at {
        if i >= first || (id && i == 1) {
            if let Some(c) = b.first_child() {
                c.set_halign(gtk::Align::End);
            }
        }
        i += 1;
        at = b.next_sibling();
    }
}

fn name_column() -> (gtk::ColumnViewColumn, Compare) {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let icon = gtk::Image::builder().pixel_size(24).build();
        let name = gtk::Label::builder().xalign(0.0).use_markup(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        b.append(&icon);
        b.append(&name);
        let row = item.property_expression("item");
        row.chain_property::<Row>("icon").bind(&icon, "gicon", gtk::Widget::NONE);
        row.chain_property::<Row>("title").bind(&name, "label", gtk::Widget::NONE);
        row.chain_property::<Row>("key").bind(&b, "name", gtk::Widget::NONE);
        item.set_child(Some(&b));
    });
    column("Name", factory, true, by_name)
}

fn headings() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, h| {
        let h = h.downcast_ref::<gtk::ListHeader>().unwrap();
        h.set_child(Some(&gtk::Label::builder().xalign(0.0).css_classes(["heading"]).build()));
    });
    factory.connect_bind(|_, h| {
        let h = h.downcast_ref::<gtk::ListHeader>().unwrap();
        let (Some(row), Some(label)) = (h.item().and_downcast::<Row>(), h.child().and_downcast::<gtk::Label>()) else { return };
        label.set_label(match row.kind() {
            Kind::App => "Apps",
            Kind::Background => "In the Background",
            Kind::System => "System",
        });
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!([0.0, 0.04, 0.06, 9.94, 9.96, 100.0].map(percent), ["0%", "0%", "0.1%", "9.9%", "10%", "100%"]);
        assert_eq!([0, 5000, 3 << 20, 1023 << 20, 3 << 30].map(memory), ["0 MB", "< 1 MB", "3 MB", "1.0 GB", "3.0 GB"]);
        assert_eq!([0.0, 1500.0, 2_340_000.0, 3e9].map(rate), ["0 KB/s", "2 KB/s", "2.3 MB/s", "3.0 GB/s"]);
    }
}
