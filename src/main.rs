use gtk::prelude::*;
use splash_task_manager::{gui, ui, widget, APP_ID};

fn main() -> gtk::glib::ExitCode {
    // what D-Bus starts for the widget on the desktop: no window, no screen
    if std::env::args().nth(1).as_deref() == Some("--widget-service") {
        return widget::serve();
    }
    let app = ui::application(APP_ID, Default::default());
    app.connect_startup(gui::startup);
    app.connect_activate(|app| drop(gui::activate(app)));
    app.run()
}
