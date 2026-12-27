//! The last minute of one or two values, as a line.

use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

pub const POINTS: usize = 61;

pub struct Graph {
    pub area: gtk::DrawingArea,
    points: RefCell<VecDeque<[f64; 2]>>,
    /// what the top is: fixed, or the highest there is
    top: Option<f64>,
    shown: Cell<f64>,
}

/// The next 1, 2 or 5 with zeros, and never less than `least`.
pub fn round_top(v: f64, least: f64) -> f64 {
    let v = v.max(least);
    let ten = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * ten).find(|t| *t >= v * 0.999).unwrap_or(v)
}

impl Graph {
    /// `class` gives the color. `top` is 100 for percents.
    pub fn new(class: &str, top: Option<f64>, height: i32) -> Rc<Graph> {
        let area = gtk::DrawingArea::builder().height_request(height).hexpand(true).css_classes(["graph", class]).accessible_role(gtk::AccessibleRole::Img).build();
        let g = Rc::new(Graph { area, points: RefCell::default(), top, shown: Cell::new(top.unwrap_or(1.0)) });
        let me = Rc::downgrade(&g);
        g.area.set_draw_func(move |a, cr, w, h| {
            if let Some(g) = me.upgrade() {
                let _ = g.draw(a, cr, w as f64, h as f64);
            }
        });
        g
    }

    pub fn push(&self, v: [f64; 2]) {
        let mut p = self.points.borrow_mut();
        p.push_back(v);
        while p.len() > POINTS {
            p.pop_front();
        }
        self.shown.set(self.top.unwrap_or_else(|| round_top(p.iter().flatten().copied().fold(0.0, f64::max), 100_000.0)));
        drop(p);
        self.area.queue_draw();
    }

    /// What the upper edge stands for.
    pub fn top(&self) -> f64 {
        self.shown.get()
    }

    fn draw(&self, a: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: f64, h: f64) -> Result<(), gtk::cairo::Error> {
        let c = a.color();
        let paint = |alpha: f64| cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, alpha);
        let (top, points) = (self.shown.get(), self.points.borrow());
        cr.set_line_width(1.0);
        paint(0.14);
        for i in 1..4 {
            let y = (h * i as f64 / 4.0).round() + 0.5;
            cr.move_to(0.0, y);
            cr.line_to(w, y);
        }
        cr.stroke()?;
        if points.len() < 2 {
            return Ok(());
        }
        // right-to-left languages too: now is where reading ends
        let mirrored = a.direction() == gtk::TextDirection::Rtl;
        let step = w / (POINTS - 1) as f64;
        let place = |i: usize, v: f64| {
            let x = w - (points.len() - 1 - i) as f64 * step;
            (if mirrored { w - x } else { x }, 1.5 + (h - 3.0) * (1.0 - (v / top).clamp(0.0, 1.0)))
        };
        let line = |k: usize| {
            for (i, v) in points.iter().enumerate() {
                let (x, y) = place(i, v[k]);
                cr.line_to(x, y);
            }
        };
        line(0);
        cr.line_to(place(points.len() - 1, 0.0).0, h);
        cr.line_to(place(0, 0.0).0, h);
        cr.close_path();
        paint(0.18);
        cr.fill()?;
        cr.set_line_width(2.0);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        paint(1.0);
        line(0);
        cr.stroke()?;
        if points.iter().any(|v| v[1] > 0.0) {
            cr.set_dash(&[2.0, 4.0], 0.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            line(1);
            cr.stroke()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tops() {
        for (v, t) in [(0.0, 100.0), (100.0, 100.0), (101.0, 200.0), (450.0, 500.0), (501.0, 1000.0), (1000.0, 1000.0)] {
            assert_eq!(super::round_top(v, 100.0), t, "{v}");
        }
    }
}
