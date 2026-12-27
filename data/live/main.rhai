// Task Manager's widget on the desktop, shown by SplashShell. A script cannot
// see what the computer does: src/widget.rs measures and draws, in a process
// that only runs while a widget is in view (developer manual, widgets.md).
const API = 1;
const RENDERER = "com.splashos.TaskManager.Renderer";
const WIDGET_SIZES = ["small", "medium", "large"];

fn widget(c, ctx) {
    if !c.frame(0, 0, ctx.width, ctx.height, 0) {
        // the first moment, or it failed
        c.gradient(0, 0, 0, ctx.height, "#22304f", "#0d1424");
        c.fill_rect(0, 0, ctx.width, ctx.height, 0);
        c.color("white", 0.6);
        c.text("Task Manager", ctx.width / 2, ctx.height / 2, 15);
    }
}
