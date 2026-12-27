//! Which processes make up which app. SplashOS starts apps in the session
//! itself, not each in a group of its own, so it is found out from the
//! programs of the installed apps and from who started whom.

use crate::end::Target;
use crate::read::Process;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    App,
    Background,
    System,
}

/// An installed app: from its .desktop file.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub command: String,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: String,
    pub name: String,
    pub icon: Option<String>,
    pub kind: Kind,
    /// places in the list of processes
    pub members: Vec<usize>,
    /// ending it ends the session
    pub session: bool,
}

impl Group {
    /// The processes that nobody else in the group started: they take the others along.
    pub fn tops(&self, all: &[Process]) -> Vec<Target> {
        let mine: Vec<i32> = self.members.iter().map(|i| all[*i].pid).collect();
        self.members.iter().map(|i| &all[*i]).filter(|p| !mine.contains(&p.parent)).map(Process::target).collect()
    }
}

/// The installed apps, looked up by program.
pub struct Catalog {
    entries: Vec<Entry>,
    programs: HashMap<PathBuf, usize>,
    folders: HashMap<PathBuf, usize>,
    ids: HashMap<String, usize>,
}

/// Programs that only start another one.
const RUNNERS: [&str; 9] = ["env", "sh", "bash", "python", "python3", "perl", "node", "gjs", "ruby"];

fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn runner(p: &str) -> bool {
    let b = base(p);
    RUNNERS.contains(&b) || b.strip_prefix("python3.").is_some_and(|v| v.bytes().all(|c| c.is_ascii_digit()))
}

/// What a command runs: past `env A=b` and `python3`.
fn program(words: &[String]) -> Option<&str> {
    words.iter().map(String::as_str).find(|w| !runner(w) && !w.starts_with('-') && !w.split('/').next().is_some_and(|f| f.contains('=')))
}

impl Catalog {
    /// `find` gives the real place of a program.
    pub fn new(mut entries: Vec<Entry>, find: impl Fn(&str) -> Option<PathBuf>) -> Catalog {
        // several entries can start one program: the plainest is the app
        entries.sort_by_key(|e| (e.hidden, e.command.split_whitespace().count(), e.id.len(), e.id.clone()));
        let (mut programs, mut folders, mut ids) = (HashMap::new(), HashMap::new(), HashMap::new());
        for (i, e) in entries.iter().enumerate() {
            ids.entry(e.id.trim_end_matches(".desktop").to_string()).or_insert(i);
            let words: Vec<String> = e.command.split_whitespace().map(|w| w.trim_matches('"').to_string()).collect();
            let Some(p) = program(&words) else { continue };
            // the id of a flatpak is what counts, not flatpak itself
            if ["flatpak", "gapplication", "gtk-launch", "xdg-open", "pkexec", "run0", "sudo"].contains(&base(p)) {
                continue;
            }
            let Some(p) = find(p) else { continue };
            // a script that starts a program beside it, as Chrome's
            if let Some(d) = p.parent().filter(|d| own_folder(d)) {
                folders.entry(d.to_path_buf()).or_insert(i);
            }
            programs.entry(p).or_insert(i);
        }
        Catalog { entries, programs, folders, ids }
    }

    fn entry(&self, p: &Process) -> Option<usize> {
        let first = p.exe.as_deref().or_else(|| p.command.first().map(Path::new))?;
        let by = |x: &Path| self.programs.get(x).or_else(|| self.folders.get(x.parent()?)).copied();
        if runner(first.to_str()?) {
            return program(&p.command).and_then(|s| by(Path::new(s)));
        }
        by(first)
    }
}

/// A folder of one app, not one where all programs are.
fn own_folder(d: &Path) -> bool {
    !matches!(d.file_name().and_then(|n| n.to_str()), None | Some("bin" | "sbin" | "libexec" | "lib" | "games"))
}

/// The part of the system a process was started in: `x.service` or `x.scope`.
fn unit(cgroup: &str) -> &str {
    cgroup.rsplit('/').find(|p| p.ends_with(".service") || p.ends_with(".scope")).unwrap_or("")
}

/// `app-flatpak-org.x.Y-123.scope` is org.x.Y.
fn flatpak(unit: &str) -> Option<&str> {
    unit.strip_prefix("app-flatpak-")?.strip_suffix(".scope")?.rsplit_once('-').map(|(id, _)| id)
}

/// The programs that make up the desktop: ending one logs out, or leaves a
/// screen with nothing on it.
pub fn is_desktop(p: &Process) -> bool {
    ["wayfire", "splash-shell", "greetd", "splash-session"].contains(&p.title()) || (p.command.first().is_some_and(|c| base(c) == "systemd") && p.command.iter().any(|a| a == "--user"))
}

fn is_helper(p: &Process) -> bool {
    ["Xwayland", "pactl", "nmcli", "(sd-pam)"].contains(&p.title())
}

const DESKTOP: &str = "desktop";
const KERNEL: &str = "kernel";

pub fn group(all: &[Process], catalog: &Catalog, me: u32) -> Vec<Group> {
    let at: HashMap<i32, usize> = all.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let entry: Vec<Option<usize>> = all.iter().map(|p| if p.uid == me && !is_helper(p) { catalog.entry(p) } else { None }).collect();
    // when who started it is gone, its neighbours in the scope still tell
    let mut scopes: HashMap<&str, usize> = HashMap::new();
    for (p, e) in all.iter().zip(&entry) {
        if let (Some(e), true) = (e, unit(&p.cgroup).ends_with(".scope") && unit(&p.cgroup).starts_with("app-")) {
            scopes.entry(unit(&p.cgroup)).or_insert(*e);
        }
    }
    let mut keys: Vec<Option<String>> = vec![None; all.len()];
    let mut groups: HashMap<String, Group> = HashMap::new();
    for i in 0..all.len() {
        // first the ones that started it
        let mut line = vec![i];
        while let Some(&up) = at.get(&all[line[line.len() - 1]].parent) {
            if keys[up].is_some() || line.contains(&up) {
                break;
            }
            line.push(up);
        }
        for i in line.into_iter().rev() {
            if keys[i].is_some() {
                continue;
            }
            let p = &all[i];
            let above = at.get(&p.parent).and_then(|u| Some((*u, keys[*u].clone()?)));
            let (key, name, icon, kind) = place(p, entry[i], &scopes, catalog, me, above.as_ref().map(|(u, k)| (&all[*u], k.as_str(), &groups[k])));
            groups
                .entry(key.clone())
                .or_insert_with(|| Group { session: key == DESKTOP, key: key.clone(), name, icon, kind, members: Vec::new() })
                .members
                .push(i);
            keys[i] = Some(key);
        }
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by(|a, b| a.key.cmp(&b.key));
    groups.iter_mut().for_each(|g| g.members.sort_by_key(|i| all[*i].pid));
    groups
}

type Place = (String, String, Option<String>, Kind);

fn place(p: &Process, entry: Option<usize>, scopes: &HashMap<&str, usize>, catalog: &Catalog, me: u32, above: Option<(&Process, &str, &Group)>) -> Place {
    if p.kernel {
        return (KERNEL.into(), "Linux".into(), None, Kind::System);
    }
    if is_desktop(p) || (is_helper(p) && above.is_none_or(|(_, k, _)| k == DESKTOP || k == KERNEL)) {
        return (DESKTOP.into(), "SplashOS Desktop".into(), Some("computer".into()), Kind::System);
    }
    let unit = unit(&p.cgroup);
    let stem = unit.strip_suffix(".service").map(|s| s.split('@').next().unwrap_or(s));
    if let Some(id) = flatpak(unit) {
        let e = catalog.ids.get(id).map(|i| &catalog.entries[*i]);
        let name = e.map_or_else(|| id.rsplit('.').next().unwrap_or(id).to_string(), |e| e.name.clone());
        return (format!("app:{id}"), name, e.and_then(|e| e.icon.clone()), Kind::App);
    }
    if p.uid != me {
        let name = stem.filter(|s| *s != "user").unwrap_or(p.title());
        return (format!("system:{name}"), name.into(), None, Kind::System);
    }
    let own = entry.or_else(|| scopes.get(unit).copied());
    let started = above.filter(|(u, _, g)| u.uid == me && g.kind != Kind::System && (stem.is_none() || crate::apps::unit(&u.cgroup) == unit));
    if let Some(i) = own {
        let e = &catalog.entries[i];
        // an app's service runs without a window; what D-Bus or the login starts may have one
        let quiet = stem.is_some_and(|s| !s.starts_with("app-") && !s.starts_with("dbus")) || p.command.iter().skip(1).any(|a| a.ends_with("-service") || a == "--daemon");
        // a part of the app that runs already
        if let (Some((_, k, g)), true) = (started, quiet) {
            if k == format!("app:{}", e.id) {
                return (g.key.clone(), g.name.clone(), g.icon.clone(), g.kind);
            }
        }
        let (word, kind) = if quiet { ("quiet", Kind::Background) } else { ("app", Kind::App) };
        return (format!("{word}:{}", e.id), e.name.clone(), e.icon.clone(), kind);
    }
    if let Some((_, _, g)) = started {
        return (g.key.clone(), g.name.clone(), g.icon.clone(), g.kind);
    }
    let name = stem.filter(|s| !s.starts_with("user")).unwrap_or(p.title());
    (format!("own:{name}"), name.into(), None, Kind::Background)
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice/";
    const SESSION: &str = "/user.slice/user-1000.slice/session-1.scope";

    fn p(pid: i32, parent: i32, command: &str, cgroup: &str) -> Process {
        let command: Vec<String> = command.split(' ').map(String::from).collect();
        let name: String = base(&command[0]).chars().take(15).collect();
        Process { pid, parent, start: pid as u64, name, exe: Some(command[0].clone().into()), command, cgroup: cgroup.into(), uid: 1000, ..Default::default() }
    }

    fn catalog() -> Catalog {
        let e = |id: &str, name: &str, command: &str| Entry { id: id.into(), name: name.into(), command: command.into(), icon: Some(id.into()), hidden: false };
        let entries = vec![
            e("term.desktop", "Terminal", "splash-terminal"),
            e("files-new.desktop", "New Files Window", "splash-files --new-window"),
            e("files.desktop", "Files", "splash-files %U"),
            e("surf.desktop", "Surf", "surf-browser %U"),
            e("chrome.desktop", "Chrome", "/usr/bin/chrome-stable %U"),
            e("tool.desktop", "Tool", "env LANG=C python3 /usr/bin/tool"),
            e("clock.desktop", "Clock", "splash-clock"),
            e("org.x.Y.desktop", "Why", "/usr/bin/flatpak run org.x.Y"),
            e("gone.desktop", "Gone", "not-installed"),
        ];
        Catalog::new(entries, |s| match base(s) {
            "surf-browser" => Some("/usr/lib/surf-browser/surf-browser".into()),
            "chrome-stable" => Some("/opt/google/chrome/google-chrome".into()),
            "not-installed" => None,
            b => Some(format!("/usr/bin/{b}").into()),
        })
    }

    fn see(all: &[Process]) -> Vec<(String, Kind, Vec<i32>)> {
        group(all, &catalog(), 1000).into_iter().map(|g| (g.name, g.kind, g.members.iter().map(|i| all[*i].pid).collect())).collect()
    }

    fn one(all: &[Process], pid: i32) -> (String, Kind) {
        see(all).into_iter().find(|g| g.2.contains(&pid)).map(|g| (g.0, g.1)).unwrap()
    }

    #[test]
    fn apps_with_all_they_started() {
        let mut all = vec![
            p(10, 1, "wayfire -c x", SESSION),
            p(11, 10, "/usr/bin/splash-shell", SESSION),
            p(12, 11, "/usr/bin/nmcli monitor", SESSION),
            // from the dash, with a build in it, listed before who started it
            p(20, 30, "/usr/bin/rustc", SESSION),
            p(30, 31, "/usr/bin/bash", SESSION),
            p(31, 11, "/usr/bin/splash-terminal", SESSION),
            // an app started from the terminal is that app
            p(32, 30, "/usr/bin/splash-files", SESSION),
            // the browser is in a scope, a part of it is not, and one lost its parent
            p(40, 11, "/usr/lib/surf-browser/surf-browser", &format!("{APPS}app-surf-40.scope")),
            p(41, 40, "/usr/lib/surf-browser/surf-browser --type=zygote", SESSION),
            p(42, 1, "/usr/libexec/helper", &format!("{APPS}app-surf-40.scope")),
            // a program of its own, from the search of the shell
            p(50, 11, "/usr/bin/odd", SESSION),
            p(60, 11, "/opt/google/chrome/chrome", SESSION),
            p(61, 11, "/usr/bin/python3.14 /usr/bin/tool", SESSION),
            p(70, 1, "/app/bin/y", &format!("{APPS}app-flatpak-org.x.Y-70.scope")),
            p(71, 1, "/app/bin/z", &format!("{APPS}app-flatpak-org.not.Known-71.scope")),
        ];
        all[14].uid = 1000;
        let is = |pid, name: &str, kind| assert_eq!(one(&all, pid), (name.to_string(), kind), "{pid}");
        for i in [10, 11, 12] {
            is(i, "SplashOS Desktop", Kind::System);
        }
        for i in [20, 30, 31] {
            is(i, "Terminal", Kind::App);
        }
        is(32, "Files", Kind::App);
        for i in [40, 41, 42] {
            is(i, "Surf", Kind::App);
        }
        is(50, "odd", Kind::Background);
        is(60, "Chrome", Kind::App);
        is(61, "Tool", Kind::App);
        is(70, "Why", Kind::App);
        is(71, "Known", Kind::App);
        let g = group(&all, &catalog(), 1000);
        let get = |n: &str| g.iter().find(|g| g.name == n).unwrap();
        assert_eq!(get("Terminal").tops(&all), [Target { pid: 31, start: 31 }]);
        assert_eq!(get("Surf").tops(&all).iter().map(|t| t.pid).collect::<Vec<_>>(), [40, 42]);
        assert!(get("SplashOS Desktop").session && !get("Terminal").session);
        // everybody is somewhere, once
        assert_eq!(g.iter().map(|g| g.members.len()).sum::<usize>(), all.len());
    }

    #[test]
    fn services_and_the_system() {
        let mut all = vec![
            p(1, 0, "/usr/lib/systemd/systemd", "/init.scope"),
            p(2, 0, "kthreadd", "/"),
            p(3, 2, "kworker/0:1", "/"),
            p(5, 1, "/usr/bin/NetworkManager", "/system.slice/NetworkManager.service"),
            p(6, 5, "/usr/bin/dhcp", "/system.slice/NetworkManager.service"),
            p(7, 1, "/usr/lib/systemd/systemd --user", "/user.slice/user-1000.slice/user@1000.service/init.scope"),
            p(8, 7, "/usr/bin/splash-clock --alarms", "/user.slice/user-1000.slice/user@1000.service/background.slice/splash-clock-alarms.service"),
            p(9, 7, "/usr/bin/splash-clock", &format!("{APPS}dbus-:1.2-clock@0.service")),
            p(10, 7, "/usr/bin/pipewire", "/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service"),
            p(11, 10, "/usr/bin/part", "/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire.service"),
            p(12, 7, "/usr/bin/dbus-daemon", "/user.slice/user-1000.slice/user@1000.service/session.slice/dbus.service"),
            p(13, 12, "/usr/bin/splash-files --gapplication-service", "/user.slice/user-1000.slice/user@1000.service/session.slice/dbus.service"),
        ];
        for i in 0..5 {
            all[i].uid = 0;
        }
        all[1].kernel = true;
        all[2].kernel = true;
        let is = |pid, name: &str, kind| assert_eq!(one(&all, pid), (name.to_string(), kind), "{pid}");
        is(1, "systemd", Kind::System);
        is(3, "Linux", Kind::System);
        is(6, "NetworkManager", Kind::System);
        is(7, "SplashOS Desktop", Kind::System);
        is(8, "Clock", Kind::Background);
        is(9, "Clock", Kind::App);
        is(11, "pipewire", Kind::Background);
        is(12, "dbus", Kind::Background);
        is(13, "Files", Kind::Background);
    }

    #[test]
    fn a_ring_of_parents() {
        // read while things changed: it must not go round for ever
        let all = vec![p(5, 6, "/usr/bin/a", ""), p(6, 5, "/usr/bin/b", "")];
        assert_eq!(see(&all).iter().map(|g| g.2.len()).sum::<usize>(), 2);
    }
}
