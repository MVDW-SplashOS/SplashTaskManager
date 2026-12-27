//! What the kernel tells about the computer and its processes. Nothing for
//! the screen: a [`Reader`] is used away from the main thread.

use crate::end::{start_of, Target};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub start: u64,
    pub name: String,
    /// the program, when we may know it
    pub exe: Option<PathBuf>,
    pub command: Vec<String>,
    pub cgroup: String,
    pub uid: u32,
    pub state: char,
    pub threads: u32,
    pub kernel: bool,
    /// percent of the whole computer
    pub cpu: f64,
    /// bytes that are its own: what it shares would count for each of them
    pub memory: u64,
    /// bytes a second, read and written; only of our own processes
    pub disk: Option<f64>,
}

impl Process {
    pub fn target(&self) -> Target {
        Target { pid: self.pid, start: self.start }
    }

    /// The kernel cuts names off at 15 letters.
    pub fn title(&self) -> &str {
        let of = |p: &str| p.rsplit('/').next().map(str::len).unwrap_or(0);
        let long = [self.exe.as_ref().and_then(|e| e.to_str()), self.command.first().map(String::as_str)];
        for p in long.into_iter().flatten() {
            let base = &p[p.len() - of(p)..];
            if self.name.len() >= 15 && base.starts_with(&self.name) {
                return base;
            }
        }
        &self.name
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cpu {
    pub model: String,
    pub load: f64,
    pub cores: Vec<f64>,
    pub mhz: Option<f64>,
    pub celsius: Option<f64>,
    pub uptime: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    /// files the system keeps at hand; makes room when needed
    pub cached: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub read: f64,
    pub written: f64,
    pub busy: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    pub id: String,
    pub wireless: bool,
    pub down: f64,
    pub up: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub id: String,
    pub name: String,
    pub load: f64,
    pub memory: Option<(u64, u64)>,
    pub celsius: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub processes: Vec<Process>,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disks: Vec<Disk>,
    pub nets: Vec<Net>,
    pub gpus: Vec<Gpu>,
}

struct Known {
    start: u64,
    /// read again a few times: a process becomes another program, and systemd
    /// puts it in a group of its own, just after it began
    looks: u8,
    ticks: u64,
    disk: Option<u64>,
    fixed: Process,
}

pub struct Reader {
    root: PathBuf,
    page: u64,
    last: Option<Instant>,
    known: HashMap<i32, Known>,
    cpus: Vec<(u64, u64)>,
    disks: HashMap<String, [u64; 3]>,
    nets: HashMap<String, [u64; 2]>,
    engines: HashMap<String, HashMap<(String, String), (u64, u64)>>,
    model: Option<String>,
}

const KERNEL_THREAD: u64 = 0x0020_0000;

impl Reader {
    /// `root` is `/`, except in tests.
    pub fn new(root: impl Into<PathBuf>) -> Reader {
        // SAFETY: only asks
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
        Reader {
            root: root.into(),
            page,
            last: None,
            known: HashMap::new(),
            cpus: Vec::new(),
            disks: HashMap::new(),
            nets: HashMap::new(),
            engines: HashMap::new(),
            model: None,
        }
    }

    fn text(&self, path: &str) -> Option<String> {
        text(&self.root.join(path))
    }

    /// `graphics`: also how busy the graphics cards are, which takes longer.
    pub fn read(&mut self, graphics: bool) -> Snapshot {
        let seconds = self.last.replace(Instant::now()).map(|t| t.elapsed().as_secs_f64());
        self.read_after(seconds, graphics)
    }

    /// For the widget: without graphics, and without the processes when nobody sees them.
    pub fn read_some(&mut self, processes: bool) -> Snapshot {
        if processes {
            return self.read(false);
        }
        let seconds = self.last.replace(Instant::now()).map(|t| t.elapsed().as_secs_f64().max(0.001));
        // what these used until now is not of the next time
        self.known.clear();
        Snapshot { cpu: self.cpu().0, memory: self.memory(), disks: self.disks(seconds), nets: self.nets(seconds), ..Default::default() }
    }

    /// With the seconds since the last time; `None` is the first.
    pub fn read_after(&mut self, seconds: Option<f64>, graphics: bool) -> Snapshot {
        let seconds = seconds.map(|s| s.max(0.001));
        let (cpu, ticks) = self.cpu();
        Snapshot {
            processes: self.processes(seconds, ticks),
            cpu,
            memory: self.memory(),
            disks: self.disks(seconds),
            nets: self.nets(seconds),
            gpus: if graphics { self.gpus(seconds) } else { Vec::new() },
        }
    }

    /// Also how many ticks went by on all cores together.
    fn cpu(&mut self) -> (Cpu, u64) {
        let now: Vec<(u64, u64)> = self.text("proc/stat").unwrap_or_default().lines().take_while(|l| l.starts_with("cpu")).filter_map(cpu_line).collect();
        let first = self.cpus.len() != now.len();
        let load = |i: usize| -> f64 {
            if first {
                return 0.0;
            }
            let (idle, all) = (now[i].0.saturating_sub(self.cpus[i].0), now[i].1.saturating_sub(self.cpus[i].1));
            if all == 0 { 0.0 } else { (100.0 * (1.0 - idle as f64 / all as f64)).clamp(0.0, 100.0) }
        };
        let cores = (1..now.len()).map(load).collect::<Vec<_>>();
        let total = if now.is_empty() { 0.0 } else { load(0) };
        let ticks = if first || now.is_empty() { 0 } else { now[0].1.saturating_sub(self.cpus[0].1) };
        let info = self.text("proc/cpuinfo").unwrap_or_default();
        let model = self.model.get_or_insert_with(|| cpu_name(&info)).clone();
        let mhz = self.mhz(&info, cores.len());
        self.cpus = now;
        let uptime = self.text("proc/uptime").and_then(|s| s.split('.').next()?.parse().ok()).unwrap_or(0);
        (Cpu { model, load: total, cores, mhz, celsius: self.cpu_celsius(), uptime }, ticks)
    }

    fn mhz(&self, info: &str, cores: usize) -> Option<f64> {
        let scaled = (0..cores).filter_map(|i| self.number(&format!("sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq"))).map(|k| k as f64 / 1000.0);
        let told = info.lines().filter(|l| l.starts_with("cpu MHz")).filter_map(|l| l.split(':').nth(1)?.trim().parse::<f64>().ok());
        // the fastest: what the busy ones run at
        scaled.reduce(f64::max).or_else(|| told.reduce(f64::max))
    }

    fn number(&self, path: &str) -> Option<u64> {
        self.text(path)?.trim().parse().ok()
    }

    fn cpu_celsius(&self) -> Option<f64> {
        let hw = names(&self.root.join("sys/class/hwmon"));
        let of = |n: &String| self.text(&format!("sys/class/hwmon/{n}/name")).is_some_and(|s| ["coretemp", "k10temp", "zenpower", "cpu_thermal"].contains(&s.trim()));
        let t = hw.iter().find(|n| of(n)).and_then(|n| self.number(&format!("sys/class/hwmon/{n}/temp1_input")));
        let zone = || {
            let z = names(&self.root.join("sys/class/thermal"));
            let z = z.iter().find(|n| self.text(&format!("sys/class/thermal/{n}/type")).is_some_and(|s| s.trim() == "x86_pkg_temp"))?;
            self.number(&format!("sys/class/thermal/{z}/temp"))
        };
        t.or_else(zone).map(|t| t as f64 / 1000.0).filter(|t| (1.0..150.0).contains(t))
    }

    fn memory(&self) -> Memory {
        let t = self.text("proc/meminfo").unwrap_or_default();
        let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024;
        let total = get("MemTotal");
        Memory {
            total,
            used: total.saturating_sub(get("MemAvailable")),
            cached: (get("Cached") + get("Buffers") + get("SReclaimable")).saturating_sub(get("Shmem")),
            swap_total: get("SwapTotal"),
            swap_used: get("SwapTotal").saturating_sub(get("SwapFree")),
        }
    }

    fn processes(&mut self, seconds: Option<f64>, ticks: u64) -> Vec<Process> {
        let mut all = Vec::with_capacity(self.known.len() + 16);
        let mut known = HashMap::with_capacity(self.known.len() + 16);
        let proc = self.root.join("proc");
        for pid in names(&proc).iter().filter_map(|n| n.parse::<i32>().ok()) {
            let dir = proc.join(pid.to_string());
            // it may end at any moment
            let Some(stat) = text(&dir.join("stat")) else { continue };
            let (Some(start), Some(open), Some(close)) = (start_of(&stat), stat.find('('), stat.rfind(')')) else { continue };
            let name = &stat[open + 1..close];
            let f: Vec<&str> = stat[close + 1..].split_whitespace().collect();
            let n = |i: usize| f.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let used = n(11) + n(12);
            let disk = text(&dir.join("io")).map(|t| io_bytes(&t));
            let old = self.known.remove(&pid).filter(|k| k.start == start);
            let (looks, before, disk_before) = old.as_ref().map_or((0, None, None), |k| (k.looks, Some(k.ticks), k.disk));
            let fixed = match old {
                Some(k) if k.looks >= 4 && k.fixed.name == name => k.fixed,
                _ => Process {
                    pid,
                    start,
                    name: name.to_string(),
                    exe: fs::read_link(dir.join("exe")).ok().map(replaced),
                    command: fs::read(dir.join("cmdline")).map(|b| command(&b)).unwrap_or_default(),
                    cgroup: text(&dir.join("cgroup")).and_then(|t| Some(t.lines().find_map(|l| l.strip_prefix("0::"))?.to_string())).unwrap_or_default(),
                    uid: text(&dir.join("status")).and_then(|t| t.lines().find_map(|l| l.strip_prefix("Uid:")?.split_whitespace().next()?.parse().ok())).unwrap_or(0),
                    kernel: n(6) & KERNEL_THREAD != 0,
                    ..Default::default()
                },
            };
            // new since the last time: all it used was since then
            let spent = if seconds.is_some() { used.saturating_sub(before.unwrap_or(0)) } else { 0 };
            let statm = text(&dir.join("statm")).unwrap_or_default();
            let mut pages = statm.split_whitespace().skip(1).filter_map(|s| s.parse::<u64>().ok());
            let own = pages.next().unwrap_or(0).saturating_sub(pages.next().unwrap_or(0));
            all.push(Process {
                parent: n(1) as i32,
                state: f.first().and_then(|s| s.chars().next()).unwrap_or('?'),
                threads: n(17) as u32,
                cpu: if ticks == 0 { 0.0 } else { (100.0 * spent as f64 / ticks as f64).min(100.0) },
                memory: own * self.page,
                disk: disk.map(|d| match (seconds, disk_before) {
                    (Some(s), Some(b)) => d.saturating_sub(b) as f64 / s,
                    _ => 0.0,
                }),
                ..fixed.clone()
            });
            known.insert(pid, Known { start, looks: (looks + 1).min(4), ticks: used, disk, fixed });
        }
        self.known = known;
        all
    }

    fn disks(&mut self, seconds: Option<f64>) -> Vec<Disk> {
        let stats = self.text("proc/diskstats").unwrap_or_default();
        let mut now = HashMap::new();
        let mut all = Vec::new();
        for l in stats.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            let Some(&id) = f.get(2) else { continue };
            // parts of a disk are not in sys/block; the others are not disks, or on one
            let dir = self.root.join("sys/block").join(id);
            if ["loop", "ram", "zram", "dm-", "md", "sr", "nbd"].iter().any(|p| id.starts_with(p)) || !dir.exists() {
                continue;
            }
            let size = text(&dir.join("size")).and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0) * 512;
            if size == 0 {
                continue;
            }
            let n = |i: usize| f.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let v = [n(5) * 512, n(9) * 512, n(12)];
            let was = self.disks.get(id).copied().unwrap_or(v);
            let per = |i: usize| seconds.map_or(0.0, |s| v[i].saturating_sub(was[i]) as f64 / s);
            let removable = text(&dir.join("removable")).is_some_and(|s| s.trim() == "1");
            let model = text(&dir.join("device/model")).map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty());
            let name = model.unwrap_or_else(|| if removable { "Removable Disk" } else { "Disk" }.into());
            all.push(Disk { id: id.into(), name, size, read: per(0), written: per(1), busy: (per(2) / 10.0).min(100.0) });
            now.insert(id.to_string(), v);
        }
        self.disks = now;
        all
    }

    fn nets(&mut self, seconds: Option<f64>) -> Vec<Net> {
        let mut now = HashMap::new();
        let mut all = Vec::new();
        for l in self.text("proc/net/dev").unwrap_or_default().lines().skip(2) {
            let Some((id, f)) = l.split_once(':') else { continue };
            let id = id.trim();
            let dir = self.root.join("sys/class/net").join(id);
            // a VPN or a virtual machine goes through one of these as well
            if !dir.join("device").exists() || text(&dir.join("operstate")).is_some_and(|s| s.trim() == "down") {
                continue;
            }
            let f: Vec<u64> = f.split_whitespace().filter_map(|s| s.parse().ok()).collect();
            let v = [f.first().copied().unwrap_or(0), f.get(8).copied().unwrap_or(0)];
            let was = self.nets.get(id).copied().unwrap_or(v);
            let per = |i: usize| seconds.map_or(0.0, |s| v[i].saturating_sub(was[i]) as f64 / s);
            all.push(Net { id: id.into(), wireless: dir.join("wireless").exists() || dir.join("phy80211").exists(), down: per(0), up: per(1) });
            now.insert(id.to_string(), v);
        }
        self.nets = now;
        all
    }

    fn gpus(&mut self, seconds: Option<f64>) -> Vec<Gpu> {
        let mut all = Vec::new();
        for id in names(&self.root.join("sys/class/drm")).into_iter().filter(|n| n.strip_prefix("card").is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()))) {
            let dir = self.root.join("sys/class/drm").join(&id).join("device");
            let driver = fs::read_link(dir.join("driver")).ok().and_then(|p| Some(p.file_name()?.to_str()?.to_string())).unwrap_or_default();
            let n = |f: &str| text(&dir.join(f)).and_then(|s| s.trim().parse::<u64>().ok());
            // looking at a card that sleeps would wake it
            let asleep = text(&dir.join("power/runtime_status")).is_some_and(|s| s.trim() == "suspended");
            let hw = names(&dir.join("hwmon")).into_iter().next();
            let celsius = hw.filter(|_| !asleep).and_then(|h| n(&format!("hwmon/{h}/temp1_input"))).map(|t| t as f64 / 1000.0);
            let mut g = Gpu { id, celsius, ..Default::default() };
            match driver.as_str() {
                "amdgpu" => {
                    g.name = "AMD Graphics".into();
                    if !asleep {
                        g.load = n("gpu_busy_percent").unwrap_or(0) as f64;
                        g.memory = n("mem_info_vram_used").zip(n("mem_info_vram_total"));
                    }
                }
                "i915" | "xe" => {
                    g.name = "Intel Graphics".into();
                    let bus = fs::canonicalize(&dir).ok().and_then(|p| Some(p.file_name()?.to_str()?.to_string())).unwrap_or_default();
                    g.load = self.engines(&bus, seconds);
                }
                "nvidia" => {
                    g.name = "NVIDIA Graphics".into();
                    if let Some(told) = (!asleep).then(|| nvidia(&dir)).flatten() {
                        g = Gpu { id: g.id, ..told };
                    }
                }
                // a virtual machine's: nobody knows how busy it is
                _ => continue,
            }
            all.push(g);
        }
        all
    }

    /// How busy the busiest part of a card is, summed over the programs that
    /// use it: Intel's drivers only tell each program's share.
    fn engines(&mut self, bus: &str, seconds: Option<f64>) -> f64 {
        let mut now = HashMap::new();
        for pid in self.known.keys() {
            let dir = self.root.join(format!("proc/{pid}"));
            for fd in names(&dir.join("fd")) {
                if fs::read_link(dir.join("fd").join(&fd)).is_ok_and(|p| p.starts_with("/dev/dri")) {
                    if let Some(t) = text(&dir.join("fdinfo").join(&fd)) {
                        now.extend(drm_engines(&t, bus));
                    }
                }
            }
        }
        let was = self.engines.insert(bus.to_string(), now.clone()).unwrap_or_default();
        engine_load(&was, &now, seconds)
    }
}

fn text(p: &Path) -> Option<String> {
    fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    v.sort();
    v
}

/// The program was updated while it ran.
fn replaced(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => s.into(),
        None => p,
    }
}

fn command(b: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = b.split(|c| *c == 0).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    while v.last().is_some_and(String::is_empty) {
        v.pop();
    }
    v
}

/// What went to and came from the disk itself, not from memory.
fn io_bytes(t: &str) -> u64 {
    let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.trim().parse::<u64>().ok()).unwrap_or(0);
    get("read_bytes:") + get("write_bytes:")
}

/// Ticks of doing nothing, and all of them.
fn cpu_line(l: &str) -> Option<(u64, u64)> {
    // time given to virtual machines is in the first two already
    let f: Vec<u64> = l.split_whitespace().skip(1).take(8).filter_map(|s| s.parse().ok()).collect();
    (f.len() >= 4).then(|| (f[3] + f.get(4).unwrap_or(&0), f.iter().sum()))
}

fn cpu_name(info: &str) -> String {
    let name = info.lines().find(|l| l.starts_with("model name") || l.starts_with("Model")).and_then(|l| l.split(':').nth(1)).unwrap_or("Processor");
    let name = name.replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    let name = name.split(" @").next().unwrap_or_default().replace(" CPU", "").replace(" Processor", "");
    name.split_whitespace().filter(|w| !w.ends_with("-Core")).collect::<Vec<_>>().join(" ")
}

type Engines = HashMap<(String, String), (u64, u64)>;

/// From a program's connection to the graphics card: who it is, and per part
/// of the card how long it was busy (of how long, or 0 for nanoseconds).
fn drm_engines(t: &str, bus: &str) -> Engines {
    let get = |k: &str| t.lines().find_map(|l| Some(l.strip_prefix(k)?.trim()));
    let (Some(client), true) = (get("drm-client-id:"), get("drm-pdev:") == Some(bus)) else { return Engines::new() };
    let mut all = Engines::new();
    for l in t.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let Some(v) = v.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) else { continue };
        if let Some(e) = k.strip_prefix("drm-engine-").filter(|e| !e.starts_with("capacity-")) {
            all.insert((client.into(), e.into()), (v, 0));
        } else if let Some(e) = k.strip_prefix("drm-cycles-") {
            let of = get(&format!("drm-total-cycles-{e}:")).and_then(|v| v.parse().ok()).unwrap_or(0);
            all.insert((client.into(), e.into()), (v, of));
        }
    }
    all
}

fn engine_load(was: &Engines, now: &Engines, seconds: Option<f64>) -> f64 {
    let Some(seconds) = seconds else { return 0.0 };
    let mut parts: HashMap<&str, f64> = HashMap::new();
    for (k, (v, of)) in now {
        let Some((v0, of0)) = was.get(k) else { continue };
        let d = v.saturating_sub(*v0) as f64;
        let share = if *of > 0 { d / of.saturating_sub(*of0).max(1) as f64 } else { d / (seconds * 1e9) };
        *parts.entry(k.1.as_str()).or_default() += share * 100.0;
    }
    parts.into_values().fold(0.0, f64::max).min(100.0)
}

/// NVIDIA's own driver tells nothing in files: its tool does.
fn nvidia(dir: &Path) -> Option<Gpu> {
    let bus = fs::canonicalize(dir).ok()?.file_name()?.to_str()?.to_string();
    let o = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu", "--format=csv,noheader,nounits", "-i", &bus])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    nvidia_line(&String::from_utf8_lossy(&o.stdout))
}

fn nvidia_line(l: &str) -> Option<Gpu> {
    let f: Vec<&str> = l.lines().next()?.split(',').map(str::trim).collect();
    let n = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok());
    let mb = |i: usize| n(i).map(|m| m as u64 * 1024 * 1024);
    Some(Gpu { id: String::new(), name: f.first()?.to_string(), load: n(1)?, memory: mb(2).zip(mb(3)), celsius: n(4) })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(PathBuf);
    impl Fake {
        fn new(name: &str) -> Fake {
            let d = std::env::temp_dir().join(format!("splash-tasks-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            Fake(d)
        }
        fn put(&self, path: &str, text: &str) {
            let p = self.0.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fn link(&self, path: &str, to: &str) {
            let p = self.0.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let _ = fs::remove_file(&p);
            std::os::unix::fs::symlink(to, p).unwrap();
        }
        fn process(&self, pid: i32, name: &str, parent: i32, ticks: u64, start: u64) {
            self.put(&format!("proc/{pid}/stat"), &format!("{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 3 0 {start} 0 0"));
            self.put(&format!("proc/{pid}/statm"), "900 300 100 0 0 0 0");
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rates() {
        let f = Fake::new("rates");
        f.put("proc/stat", "cpu 100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\nintr 5\n");
        f.put("proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 400 kB\nBuffers: 10 kB\nCached: 300 kB\nShmem: 50 kB\nSwapTotal: 100 kB\nSwapFree: 25 kB\nSReclaimable: 40 kB\n");
        f.process(5, "a b) (c", 1, 10, 7);
        f.put("proc/5/io", "rchar: 9\nread_bytes: 1000\nwrite_bytes: 0\ncancelled_write_bytes: 7\n");
        f.put("proc/diskstats", " 8 0 sda 1 0 10 0 1 0 20 0 0 100 0\n 8 1 sda1 1 0 10 0 1 0 20 0 0 100 0\n 7 0 loop0 1 0 10 0 1 0 20 0 0 100 0\n");
        f.put("sys/block/sda/size", "2000\n");
        f.put("sys/block/loop0/size", "2000\n");
        f.put("sys/block/sda/device/model", "Fast  Disk   \n");
        f.put("proc/net/dev", "a\nb\n  lo: 5 0 0 0 0 0 0 0 5\nwlan0: 100 0 0 0 0 0 0 0 50 0\ntun0: 9 0 0 0 0 0 0 0 9 0\n");
        f.put("sys/class/net/wlan0/device/x", "");
        f.put("sys/class/net/wlan0/wireless/x", "");
        let mut r = Reader::new(&f.0);
        let s = r.read_after(None, true);
        assert_eq!((s.cpu.load, s.processes[0].cpu, s.processes[0].disk, s.disks[0].read, s.nets[0].down), (0.0, 0.0, Some(0.0), 0.0, 0.0));
        assert_eq!((s.disks.len(), s.nets.len(), s.disks[0].name.as_str(), s.disks[0].size), (1, 1, "Fast Disk", 1_024_000));
        assert_eq!(s.memory, Memory { total: 1_024_000, used: 614_400, cached: 307_200, swap_total: 102_400, swap_used: 76_800 });
        assert!(s.nets[0].wireless);
        let p = &s.processes[0];
        assert_eq!((p.name.as_str(), p.parent, p.start, p.threads, p.memory), ("a b) (c", 1, 7, 3, 200 * r.page));

        // two seconds later: 200 ticks, half of them busy, 50 by process 5
        f.put("proc/stat", "cpu 200 0 100 900 0 0 0 0 0 0\ncpu0 150 0 50 400 0 0 0 0\ncpu1 50 0 50 500 0 0 0 0\n");
        f.process(5, "a b) (c", 1, 60, 7);
        f.put("proc/5/io", "read_bytes: 3000\nwrite_bytes: 2000\n");
        f.process(6, "new", 5, 20, 9);
        f.put("proc/diskstats", " 8 0 sda 1 0 14 0 1 0 28 0 0 1100 0\n");
        f.put("proc/net/dev", "a\nb\nwlan0: 300 0 0 0 0 0 0 0 90 0\n");
        let s = r.read_after(Some(2.0), false);
        assert_eq!((s.cpu.load, s.cpu.cores.clone()), (50.0, vec![100.0, 0.0]));
        assert_eq!(s.processes.iter().map(|p| (p.pid, p.cpu, p.disk)).collect::<Vec<_>>(), [(5, 25.0, Some(2000.0)), (6, 10.0, None)]);
        assert_eq!((s.disks[0].read, s.disks[0].written, s.disks[0].busy), (1024.0, 2048.0, 50.0));
        assert_eq!((s.nets[0].down, s.nets[0].up), (100.0, 20.0));

        // the number went to another process: nothing of the old one counts
        f.put("proc/stat", "cpu 300 0 100 1000 0 0 0 0 0 0\ncpu0 250 0 50 400 0 0 0 0\ncpu1 50 0 50 600 0 0 0 0\n");
        f.process(5, "other", 1, 4, 99);
        let s = r.read_after(Some(2.0), false);
        assert_eq!((s.processes[0].name.as_str(), s.processes[0].cpu, s.processes[0].disk), ("other", 2.0, Some(0.0)));
        // a network that starts again at nothing
        f.put("proc/net/dev", "a\nb\nwlan0: 3 0 0 0 0 0 0 0 1 0\n");
        assert_eq!(r.read_after(Some(1.0), false).nets[0].down, 0.0);
    }

    #[test]
    fn names_and_heat() {
        assert_eq!(cpu_name("processor : 0\nmodel name\t: AMD Ryzen 9 7950X 16-Core Processor\n"), "AMD Ryzen 9 7950X");
        assert_eq!(cpu_name("model name : Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz\n"), "Intel Core i7-8550U");
        assert_eq!(cpu_name(""), "Processor");
        let f = Fake::new("heat");
        f.put("sys/class/hwmon/hwmon0/name", "nvme\n");
        f.put("sys/class/hwmon/hwmon0/temp1_input", "30000\n");
        let mut r = Reader::new(&f.0);
        assert_eq!(r.read_after(None, false).cpu.celsius, None);
        f.put("sys/class/hwmon/hwmon1/name", "k10temp\n");
        f.put("sys/class/hwmon/hwmon1/temp1_input", "61250\n");
        f.put("sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq", "4200000\n");
        f.put("proc/stat", "cpu 1 1 1 1\ncpu0 1 1 1 1\n");
        let c = r.read_after(None, false).cpu;
        assert_eq!((c.celsius, c.mhz), (Some(61.25), Some(4200.0)));
        let p = Process { name: "splash-task-man".into(), exe: Some("/usr/bin/splash-task-manager".into()), ..Default::default() };
        assert_eq!(p.title(), "splash-task-manager");
        assert_eq!(command(b"a\0b c\0\0"), ["a", "b c"]);
        assert_eq!(replaced("/usr/bin/x (deleted)".into()), PathBuf::from("/usr/bin/x"));
    }

    #[test]
    fn graphics() {
        let f = Fake::new("gpu");
        f.put("sys/class/drm/card0/device/gpu_busy_percent", "37\n");
        f.put("sys/class/drm/card0/device/mem_info_vram_used", "1000\n");
        f.put("sys/class/drm/card0/device/mem_info_vram_total", "4000\n");
        f.put("sys/class/drm/card0/device/hwmon/hwmon3/temp1_input", "52000\n");
        f.link("sys/class/drm/card0/device/driver", "../../amdgpu");
        f.put("sys/class/drm/card0-DP-1/status", "connected");
        f.link("sys/class/drm/card2/x", "y");
        // Intel: the first is the whole path of the card
        f.put("sys/devices/0000:00:02.0/vendor", "");
        f.link("sys/class/drm/card1/device", "../../../devices/0000:00:02.0");
        f.link("sys/devices/0000:00:02.0/driver", "../i915");
        f.process(5, "game", 1, 0, 7);
        f.link("proc/5/fd/3", "/dev/dri/renderD128");
        f.link("proc/5/fd/4", "/dev/null");
        let info = |ns: u64| format!("pos: 0\ndrm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 8\ndrm-engine-render: {ns} ns\ndrm-engine-capacity-video: 2\ndrm-engine-copy: 5 ns\n");
        f.put("proc/5/fdinfo/3", &info(1_000_000_000));
        let mut r = Reader::new(&f.0);
        let g = r.read_after(None, true).gpus;
        assert_eq!(g[0], Gpu { id: "card0".into(), name: "AMD Graphics".into(), load: 37.0, memory: Some((1000, 4000)), celsius: Some(52.0) });
        assert_eq!((g.len(), g[1].name.as_str(), g[1].load), (2, "Intel Graphics", 0.0));
        f.put("proc/5/fdinfo/3", &info(1_500_000_000));
        assert_eq!(r.read_after(Some(1.0), true).gpus[1].load, 50.0);
        // a card that sleeps is left alone
        f.put("sys/class/drm/card0/device/power/runtime_status", "suspended\n");
        assert_eq!(r.read_after(Some(1.0), true).gpus[0].load, 0.0);
        // the newer driver of Intel counts cycles
        let xe = |a: u64, b: u64| drm_engines(&format!("drm-pdev: b\ndrm-client-id: 1\ndrm-cycles-rcs: {a}\ndrm-total-cycles-rcs: {b}\n"), "b");
        assert_eq!(engine_load(&xe(10, 100), &xe(35, 200), Some(9.0)), 25.0);
        let n = nvidia_line("NVIDIA GeForce RTX 4070, 12, 1024, 12282, 45\n").unwrap();
        assert_eq!((n.name.as_str(), n.load, n.memory, n.celsius), ("NVIDIA GeForce RTX 4070", 12.0, Some((1 << 30, 12282 << 20)), Some(45.0)));
        assert_eq!(nvidia_line("No devices were found\n"), None);
    }

    #[test]
    fn this_computer() {
        let mut r = Reader::new("/");
        r.read(true);
        let t = Instant::now();
        let mut x = 0u64;
        while t.elapsed().as_millis() < 400 {
            x = x.wrapping_mul(31).wrapping_add(1);
        }
        assert_ne!(x, 1);
        let s = r.read(true);
        let me = s.processes.iter().find(|p| p.pid as u32 == std::process::id()).unwrap();
        let one = 100.0 / s.cpu.cores.len() as f64;
        assert!(me.cpu > one * 0.5, "{} of {one}", me.cpu);
        assert!(me.memory > 100_000 && s.memory.used < s.memory.total && s.cpu.uptime > 0);
        assert!(s.processes.iter().any(|p| p.kernel));
        assert!(s.processes.iter().map(|p| p.cpu).sum::<f64>() <= 105.0);
    }
}
