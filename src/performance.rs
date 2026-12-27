//! The page with a graph for each part of the computer.

use crate::graph::Graph;
use crate::read::Snapshot;
use crate::table::{memory, percent, rate};
use adw::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

pub struct Card {
    pub id: String,
    pub widget: gtk::Box,
    name: gtk::Label,
    pub value: gtk::Label,
    pub facts: gtk::Label,
    graph: Rc<Graph>,
    /// what the top of the graph is, when that changes
    top: Option<gtk::Label>,
    cores: Option<gtk::Box>,
}

pub struct Performance {
    pub widget: gtk::ScrolledWindow,
    flow: gtk::FlowBox,
    pub cards: RefCell<Vec<Rc<Card>>>,
}

fn label(class: &[&str], x: f32) -> gtk::Label {
    gtk::Label::builder().xalign(x).css_classes(class.iter().copied().collect::<Vec<_>>()).ellipsize(gtk::pango::EllipsizeMode::End).build()
}

impl Card {
    /// `rates`: the graph is of bytes a second, else of percents.
    fn new(id: &str, class: &str, rates: bool, cores: usize) -> Rc<Card> {
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["card", "part"]).build();
        let (name, value, facts) = (label(&["heading"], 0.0), label(&["value", "numeric"], 1.0), label(&["dim-label", "caption", "numeric"], 0.0));
        name.set_hexpand(true);
        value.set_ellipsize(gtk::pango::EllipsizeMode::None);
        facts.set_wrap(true);
        facts.set_lines(2);
        // else it asks for all the room of its text, and there is one card in a row
        facts.set_max_width_chars(30);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.append(&name);
        head.append(&value);
        let graph = Graph::new(class, (!rates).then_some(100.0), 110);
        let over = gtk::Overlay::builder().child(&graph.area).css_classes(["plot"]).overflow(gtk::Overflow::Hidden).build();
        let top = rates.then(|| {
            let l = label(&["dim-label", "caption", "numeric", "top"], 0.0);
            l.set_halign(gtk::Align::Start);
            l.set_valign(gtk::Align::Start);
            over.add_overlay(&l);
            l
        });
        widget.append(&head);
        widget.append(&over);
        let cores = (cores > 1).then(|| {
            let b = gtk::Box::builder().spacing(3).homogeneous(true).css_classes(["cores", class]).tooltip_text("How busy each core is").build();
            for _ in 0..cores {
                let l = gtk::LevelBar::builder().orientation(gtk::Orientation::Vertical).inverted(true).height_request(28).max_value(100.0).hexpand(true).build();
                // its own colors mean "nearly empty" and "full"
                for o in ["low", "high", "full"] {
                    l.remove_offset_value(Some(o));
                }
                b.append(&l);
            }
            widget.append(&b);
            b
        });
        widget.append(&facts);
        Rc::new(Card { id: id.into(), widget, name, value, facts, graph, top, cores })
    }

    fn put(&self, name: &str, value: &str, facts: &[String], point: [f64; 2]) {
        self.name.set_label(name);
        self.value.set_label(value);
        self.facts.set_label(&facts.join(" · "));
        self.graph.push(point);
        if let Some(t) = &self.top {
            t.set_label(&rate(self.graph.top()));
        }
        self.graph.area.update_property(&[gtk::accessible::Property::Label(&format!("{name}: {value}"))]);
    }
}

fn degrees(c: Option<f64>) -> Option<String> {
    c.map(|c| format!("{c:.0} °C"))
}

pub fn uptime(s: u64) -> String {
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    let days = if d == 1 { "1 day".into() } else { format!("{d} days") };
    match (d, h) {
        (0, 0) => format!("On for {m} min"),
        (0, _) => format!("On for {h} h {m} min"),
        _ => format!("On for {days}, {h} h"),
    }
}

impl Performance {
    pub fn new() -> Performance {
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .valign(gtk::Align::Start)
            .build();
        let clamp = adw::Clamp::builder().maximum_size(1100).child(&flow).build();
        let widget = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();
        Performance { widget, flow, cards: RefCell::default() }
    }

    /// The card `id`, made when it is new, at `place`.
    fn card(&self, place: usize, id: &str, class: &str, rates: bool, cores: usize) -> Rc<Card> {
        if let Some(c) = self.cards.borrow().iter().find(|c| c.id == id) {
            return c.clone();
        }
        let c = Card::new(id, class, rates, cores);
        let place = place.min(self.cards.borrow().len());
        self.flow.insert(&c.widget, place as i32);
        if let Some(p) = c.widget.parent() {
            p.set_focusable(false);
            p.set_size_request(320, -1);
        }
        self.cards.borrow_mut().insert(place, c.clone());
        c
    }

    pub fn update(&self, s: &Snapshot) {
        let gone: Vec<_> = {
            let there = |id: &str| id == "cpu" || id == "memory" || s.disks.iter().any(|d| d.id == id) || s.nets.iter().any(|n| n.id == id) || s.gpus.iter().any(|g| g.id == id);
            let mut cards = self.cards.borrow_mut();
            let gone = cards.iter().filter(|c| !there(&c.id)).cloned().collect();
            cards.retain(|c| there(&c.id));
            gone
        };
        gone.iter().for_each(|c| self.flow.remove(&c.widget));

        let c = self.card(0, "cpu", "cpu", false, s.cpu.cores.len());
        let mut facts = vec![s.cpu.model.clone(), if s.cpu.cores.len() == 1 { "1 core".into() } else { format!("{} cores", s.cpu.cores.len()) }];
        facts.extend(s.cpu.mhz.map(|m| format!("{:.1} GHz", m / 1000.0)));
        facts.extend(degrees(s.cpu.celsius));
        facts.push(format!("{} processes", s.processes.len()));
        facts.push(uptime(s.cpu.uptime));
        c.put("Processor", &percent(s.cpu.load), &facts, [s.cpu.load, 0.0]);
        if let Some(b) = &c.cores {
            let mut w = b.first_child();
            for v in &s.cpu.cores {
                let Some(l) = w else { break };
                w = l.next_sibling();
                l.downcast_ref::<gtk::LevelBar>().unwrap().set_value(*v);
            }
        }

        let m = &s.memory;
        let used = if m.total == 0 { 0.0 } else { 100.0 * m.used as f64 / m.total as f64 };
        let mut facts = vec![format!("{} of {}", memory(m.used), memory(m.total)), format!("{} of files kept at hand", memory(m.cached))];
        if m.swap_total > 0 {
            facts.push(format!("Swap: {} of {}", memory(m.swap_used), memory(m.swap_total)));
        }
        self.card(1, "memory", "memory", false, 0).put("Memory", &percent(used), &facts, [used, 0.0]);

        let mut place = 2;
        for g in &s.gpus {
            let facts: Vec<String> = g.memory.map(|(u, t)| format!("{} of {} graphics memory", memory(u), memory(t))).into_iter().chain(degrees(g.celsius)).collect();
            self.card(place, &g.id, "gpu", false, 0).put(&g.name, &percent(g.load), &facts, [g.load, 0.0]);
            place += 1;
        }
        for n in &s.nets {
            let name = if n.wireless { "Wi-Fi" } else { "Wired Network" };
            let more = s.nets.iter().filter(|o| o.wireless == n.wireless).count() > 1;
            let name = if more { format!("{name} ({})", n.id) } else { name.into() };
            let facts = [format!("Receiving {}", rate(n.down)), format!("Sending {} (dotted)", rate(n.up))];
            self.card(place, &n.id, "net", true, 0).put(&name, &rate(n.down + n.up), &facts, [n.down, n.up]);
            place += 1;
        }
        for d in &s.disks {
            let facts = [format!("Reading {}", rate(d.read)), format!("Writing {} (dotted)", rate(d.written)), format!("{} busy", percent(d.busy)), gtk::glib::format_size(d.size).to_string()];
            self.card(place, &d.id, "disk", true, 0).put(&d.name, &rate(d.read + d.written), &facts, [d.read, d.written]);
            place += 1;
        }
    }
}

impl Default for Performance {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn how_long() {
        assert_eq!([59, 3700, 90_000, 200_000].map(super::uptime), ["On for 0 min", "On for 1 h 1 min", "On for 1 day, 1 h", "On for 2 days, 7 h"]);
    }
}
