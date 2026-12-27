# Task Manager

What runs on the computer, what it uses, and ending what hangs. The SplashOS
task manager, written in Rust with GTK 4 and libadwaita. `Ctrl+Shift+Esc` opens
it from anywhere.

- **Apps**: each app with everything it started added up, by its own name and
  icon; under it what runs in the background, and the system. *End* asks an app
  to stop, *Force Quit* does not ask.
- **Processes**: every one of them, with its user. Click a column to sort,
  type to search in names, numbers and commands.
- **Performance**: the last minute of the processor and each core, memory,
  graphics, networks and disks.

- **Widget**: right-click the desktop, Add Widget. Small has the processor and
  memory, medium also the busiest apps, large also the network, the disks and
  what the apps have in memory. A press opens Task Manager.

Details (double click, or `Alt+Enter`) shows the processes of an app, and the
command, user and start of a process. `Delete` ends what is chosen,
`Shift+Delete` forces it.

The order stays as it is while the pointer moves over the list: what is about
to be clicked does not run away.

## What the numbers are

- **Processor**: of the whole computer, all cores together are 100%.
- **Memory**: what is a program's own. Libraries that several share are not
  counted, else they would count for each of them.
- **Disk**: read and written together. The kernel only tells it of your own
  processes.
- **Graphics**: AMD's cards tell it themselves; for Intel's it is added up
  from the programs that use them; NVIDIA's driver is asked through
  `nvidia-smi`. A card that sleeps is not woken. In a virtual machine nothing
  tells how busy it is, so there is no graph.

## What belongs to which app

SplashOS starts apps in the session itself, so there is no group per app to
look at. `src/apps.rs` goes by the programs of the installed apps, by Flatpak's
and the browsers' scopes, and by who started whom: a build in the terminal
counts for Terminal, Files started from there is Files.

## Ending

A process is held on to with a pidfd and its start is compared, so that a
number that went to another process is never hit. What is not yours goes
through `splash-task-manager-helper`, which runs as root after polkit asked for
the password (`com.splashos.TaskManager.end`). The first process and the kernel
cannot be ended; for the desktop it warns that you will be logged out.

| File | What |
|------|------|
| `src/read.rs` | reads `/proc` and `/sys`, away from the main thread |
| `src/apps.rs` | which processes make up which app |
| `src/end.rs`, `src/helper.rs` | ending, also as root |
| `src/table.rs` | the lists |
| `src/performance.rs`, `src/graph.rs` | the graphs |
| `src/gui.rs` | the window |
| `src/widget.rs`, `data/live/main.rhai` | the widget on the desktop |

## The widget

SplashShell runs `data/live/main.rhai`, which only shows frames that
`splash-task-manager --widget-service` draws. D-Bus starts that when a widget
comes into view, and it ends when nobody asked for a frame for 30 seconds: a
window that covers the desktop, or no widget any more. It looks every two
seconds, without GTK's window system: half a percent of a core and 8 MB. The
apps are ordered by what they used over the last few looks, so that they do not
change places all the time.

## Building

```sh
cargo build --release
```

Needs GTK 4.12+ and libadwaita 1.5+. On SplashOS that libadwaita is
[SplashAdwaita](https://github.com/MVDW-SplashOS/SplashAdwaita), a drop-in
replacement: the app gets the SplashOS look from it without any code of its
own.

`packaging/` is the SplashBuilder recipe. `.github/workflows/package.yml`
publishes the source tarball with the vendored crates as `v<version>`.

## Tests

```sh
cargo test --lib
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a cargo test --test gui
```

The GUI test starts programs of its own, finds them in the lists and ends them;
without unsetting `WAYLAND_DISPLAY` it would open on your own desktop.
`PART=lists`, `ending` or `graphs` runs a part, `SPLASH_SHOTS=<dir>` saves
pictures.

## License

GPL-3.0-or-later.
