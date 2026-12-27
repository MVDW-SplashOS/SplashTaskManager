use gtk::prelude::*;
use splash_task_manager::{gui, ui, APP_ID};

fn main() -> gtk::glib::ExitCode {
    let app = ui::application(APP_ID, Default::default());
    app.connect_startup(gui::startup);
    app.connect_activate(|app| drop(gui::activate(app)));
    app.run()
}
