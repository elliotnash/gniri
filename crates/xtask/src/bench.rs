// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask bench`: what the shell costs while it moves.
//!
//! Each scenario plays a scene with animations on, in a release build, then
//! does the same thing a few times over. The round in the middle counts, by
//! instructions: unlike CPU time they don't depend on the clock speed.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use niri_ipc::Action;
use serde::{Deserialize, Serialize};

use crate::check;
use crate::pointer::Pointer;
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions};
use crate::tree;

const ROUNDS: usize = 3;
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(clap::Args)]
pub struct Options {
    /// Only the scenarios whose names start with one of these.
    scenarios: Vec<String>,
    /// Keep the results as target/visual/bench/<NAME>.json.
    #[arg(long, value_name = "NAME")]
    save: Option<String>,
    /// Compare with results kept before.
    #[arg(long, value_name = "NAME")]
    against: Option<String>,
    /// Record one round of each with `perf record` instead, as
    /// target/visual/bench/<SCENARIO>.perf.
    #[arg(long, conflicts_with_all = ["save", "against"])]
    record: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Surface {
    frames: u32,
    layout: u64,
    paint: u64,
    longest: u64,
}

/// What one round took.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Cost {
    /// Instructions in user space.
    gniri: u64,
    niri: u64,
    /// Nanoseconds the GPU worked for each, where its driver says.
    #[serde(default)]
    gniri_gpu: Option<u64>,
    #[serde(default)]
    niri_gpu: Option<u64>,
    surfaces: BTreeMap<String, Surface>,
}

type Results = BTreeMap<String, Cost>;

struct Stage {
    session: Session,
    pointer: Pointer,
}

impl Stage {
    fn msg(&self, arguments: &[&str]) -> Result<()> {
        self.session.gniri_msg(arguments).map(drop)
    }

    fn rest(&self, milliseconds: u64) {
        std::thread::sleep(Duration::from_millis(milliseconds));
    }

    /// Asks for something and gives it time to move.
    fn step(&self, arguments: &[&str], milliseconds: u64) -> Result<()> {
        self.msg(arguments)?;
        self.rest(milliseconds);
        Ok(())
    }

    fn act(&self, action: Action, milliseconds: u64) -> Result<()> {
        self.session.action(action)?;
        self.rest(milliseconds);
        Ok(())
    }

    /// A widget's box on the output.
    fn area(&self, namespace: &str, selector: &str) -> Result<[f64; 4]> {
        let surface = check::surface(&self.session, namespace)?
            .ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
        let (left, top) = check::surface_origin(&self.session, &surface)?;
        let [x, y, width, height] = tree::rect(tree::select(&surface["tree"], selector)?, "box")?;
        Ok([left + x, top + y, width, height])
    }

    /// Takes the pointer along the middle of a widget and back.
    fn sweep(&mut self, [x, y, width, height]: [f64; 4]) -> Result<()> {
        let middle = y + height / 2.0;
        self.pointer.move_to((x + 2.0, middle))?;
        self.pointer.glide_to((x + width - 2.0, middle))?;
        self.pointer.glide_to((x + 2.0, middle))
    }
}

struct Scenario {
    name: &'static str,
    scene: &'static str,
    prepare: fn(&mut Stage) -> Result<()>,
    round: fn(&mut Stage) -> Result<()>,
}

fn ready(_: &mut Stage) -> Result<()> {
    Ok(())
}

fn no_menu(stage: &mut Stage) -> Result<()> {
    stage.step(&["debug", "close-menu"], 400)
}

const OVERVIEW: &str = "gniri-overview";

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "idle",
        scene: "panel",
        prepare: ready,
        round: |stage| {
            stage.rest(3000);
            Ok(())
        },
    },
    Scenario {
        name: "media",
        scene: "media",
        prepare: ready,
        round: |stage| stage.step(&["debug", "media", "playing", "--at", "14"], 8000),
    },
    Scenario {
        name: "claude-indicator",
        scene: "claude",
        prepare: ready,
        round: |stage| {
            stage.rest(4000);
            Ok(())
        },
    },
    Scenario {
        name: "claude-menu",
        scene: "claude",
        prepare: ready,
        round: |stage| {
            for _ in 0..6 {
                stage.step(&["claude", "menu"], 450)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "workspaces",
        scene: "panel",
        prepare: |stage| {
            stage.session.spawn_window("#f6f5f4")?;
            stage.act(Action::FocusWorkspaceDown {}, 400)?;
            stage.session.spawn_window("#f6f5f4")?;
            stage.act(Action::FocusWorkspaceUp {}, 400)
        },
        round: |stage| {
            for _ in 0..4 {
                stage.act(Action::FocusWorkspaceDown {}, 400)?;
                stage.act(Action::FocusWorkspaceUp {}, 400)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "focus",
        scene: "app-grid",
        prepare: |stage| {
            for _ in 0..3 {
                stage.session.spawn_window("#f6f5f4")?;
            }
            stage.act(Action::CloseOverview {}, 600)
        },
        round: |stage| {
            for _ in 0..10 {
                stage.act(Action::FocusColumnLeft {}, 100)?;
                stage.act(Action::FocusColumnRight {}, 100)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "titles",
        scene: "app-grid",
        prepare: |stage| {
            for _ in 0..3 {
                stage.session.spawn_window("#f6f5f4")?;
            }
            stage
                .session
                .spawn_debug_window_with(&["--title", "gniri", "--busy", "50"])?;
            stage.act(Action::CloseOverview {}, 600)
        },
        round: |stage| {
            stage.rest(4000);
            Ok(())
        },
    },
    Scenario {
        name: "quick-settings",
        scene: "quick-settings",
        prepare: no_menu,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-menu", "quick-settings"], 450)?;
                stage.step(&["debug", "close-menu"], 400)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "quick-settings-submenu",
        scene: "quick-settings",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-submenu", "wifi"], 450)?;
                stage.step(&["debug", "open-submenu", "power-mode"], 450)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "volume",
        scene: "quick-settings",
        prepare: ready,
        round: |stage| {
            for _ in 0..8 {
                stage.step(&["volume", "up"], 80)?;
            }
            for _ in 0..8 {
                stage.step(&["volume", "down"], 80)?;
            }
            stage.rest(1800);
            Ok(())
        },
    },
    Scenario {
        name: "date-menu",
        scene: "date-menu-long",
        prepare: no_menu,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-menu", "date-menu"], 450)?;
                stage.step(&["debug", "close-menu"], 400)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "date-menu-group",
        scene: "date-menu-long",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-group", "system"], 450)?;
                stage.step(&["debug", "open-group", "app:org.gnome.Software"], 450)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "date-menu-scroll",
        scene: "date-menu-long",
        prepare: |stage| {
            stage.step(&["debug", "open-group", "system"], 450)?;
            let [x, y, width, height] = stage.area("gniri-stage", ".message-list")?;
            stage.pointer.move_to((x + width / 2.0, y + height / 2.0))
        },
        round: |stage| {
            for direction in [1.0, -1.0, 1.0, -1.0] {
                for _ in 0..30 {
                    stage.pointer.scroll(direction * 12.0)?;
                    stage.rest(12);
                }
            }
            Ok(())
        },
    },
    Scenario {
        name: "banner",
        scene: "panel",
        prepare: ready,
        round: |stage| {
            stage.step(
                &[
                    "debug",
                    "notify",
                    "--app",
                    "Chat",
                    "--transient",
                    "Hello",
                    "There",
                ],
                5200,
            )
        },
    },
    Scenario {
        name: "osd",
        scene: "panel",
        prepare: ready,
        round: |stage| {
            for level in ["0.1", "0.3", "0.5", "0.7", "0.9", "0.7", "0.5", "0.3"] {
                let icon = "audio-volume-high-symbolic";
                stage.step(&["debug", "osd", icon, "--level", level], 120)?;
            }
            stage.rest(2000);
            Ok(())
        },
    },
    Scenario {
        name: "overview",
        scene: "overview",
        prepare: |stage| stage.act(Action::CloseOverview {}, 600),
        round: |stage| {
            for _ in 0..4 {
                stage.act(Action::OpenOverview {}, 600)?;
                stage.act(Action::CloseOverview {}, 600)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "overview-search",
        scene: "search-long",
        prepare: ready,
        round: |stage| {
            for text in ["c", "ca", "cal", "calc", "cal", "ca", "c", ""] {
                stage.step(&["debug", "search", text], 200)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "dash-hover",
        scene: "overview",
        prepare: ready,
        round: |stage| {
            let dash = stage.area(OVERVIEW, "#dash")?;
            stage.sweep(dash)?;
            stage.sweep(dash)
        },
    },
    Scenario {
        name: "app-grid",
        scene: "app-grid",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "show-apps", "--off"], 500)?;
                stage.step(&["debug", "show-apps"], 500)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "app-grid-pages",
        scene: "app-grid",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "page", "1"], 500)?;
                stage.step(&["debug", "page", "0"], 500)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "app-grid-hover",
        scene: "app-grid",
        prepare: ready,
        round: |stage| {
            let middle = [200.0, 300.0, 880.0, 160.0];
            stage.sweep(middle)?;
            stage.sweep(middle)
        },
    },
    Scenario {
        name: "app-grid-drag",
        scene: "app-grid",
        prepare: ready,
        round: |stage| {
            let first = stage.area(OVERVIEW, ".icon-grid .overview-tile:0")?;
            let middle = (first[0] + first[2] / 2.0, first[1] + first[3] / 2.0);
            let pointer = &mut stage.pointer;
            pointer.move_to(middle)?;
            pointer.press()?;
            pointer.glide_to((middle.0 + 500.0, middle.1 + 60.0))?;
            pointer.glide_to((middle.0 + 20.0, middle.1 - 60.0))?;
            // Where it came from, so that every round has the same grid.
            pointer.glide_to(middle)?;
            pointer.release()?;
            stage.rest(600);
            Ok(())
        },
    },
    Scenario {
        name: "app-folder",
        scene: "app-grid-folders",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-folder", "Utilities"], 500)?;
                stage.step(&["debug", "close-folder"], 500)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "quick-search-type",
        scene: "quick-search",
        prepare: ready,
        round: |stage| {
            for text in ["s", "se", "set", "sett", "set", "se", "s", ""] {
                stage.step(&["debug", "quick-search", text], 200)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "quick-search-open",
        scene: "quick-search",
        prepare: |stage| stage.step(&["search"], 400),
        round: |stage| {
            for _ in 0..8 {
                stage.step(&["search"], 450)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "tray-menu",
        scene: "tray",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["debug", "open-tray-menu"], 450)?;
                stage.step(&["debug", "close-menu"], 400)?;
            }
            Ok(())
        },
    },
    Scenario {
        name: "bar-hover",
        scene: "tray",
        prepare: ready,
        round: |stage| {
            let bar = [0.0, 4.0, 1280.0, 24.0];
            stage.sweep(bar)?;
            stage.sweep(bar)
        },
    },
    Scenario {
        name: "dialog",
        scene: "panel",
        prepare: ready,
        round: |stage| {
            for _ in 0..4 {
                stage.step(&["log-out"], 450)?;
                stage.step(&["debug", "close-dialog"], 450)?;
            }
            Ok(())
        },
    },
];

/// A `perf` attached to a process, from [`Perf::start`] to [`Perf::stop`].
struct Perf {
    process: Child,
    output: PathBuf,
    pipes: [PathBuf; 2],
}

impl Perf {
    fn start(arguments: &[&str], output: PathBuf) -> Result<Self> {
        let pipes = ["control", "answer"].map(|name| output.with_extension(name));
        let [control, answer] = &pipes;
        for pipe in &pipes {
            let _ = fs::remove_file(pipe);
            if !Command::new("mkfifo").arg(pipe).status()?.success() {
                bail!("cannot make {}", pipe.display());
            }
        }
        let process = Command::new("perf")
            .args(arguments)
            .arg("--delay=-1")
            .arg(format!(
                "--control=fifo:{},{}",
                control.display(),
                answer.display()
            ))
            .arg("-o")
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting perf")?;

        // Opened for both, so that neither waits for perf to have them.
        let open = |path: &Path| OpenOptions::new().read(true).write(true).open(path);
        let answer = open(answer)?;
        // Open until perf has answered: a pipe nobody has open forgets what
        // was written to it.
        let mut control = open(control)?;
        control.write_all(b"enable\n")?;
        let mut perf = Self {
            process,
            output,
            pipes,
        };
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(answer).read_line(&mut line);
            let _ = sender.send(());
        });
        if receiver.recv_timeout(ATTACH_TIMEOUT).is_err() {
            let _ = perf.process.kill();
            let _ = perf.process.wait();
            bail!("perf did not attach");
        }
        Ok(perf)
    }

    /// Returns the file it wrote.
    fn stop(mut self) -> Result<PathBuf> {
        Command::new("kill")
            .args(["-INT", &self.process.id().to_string()])
            .status()?;
        self.process.wait()?;
        for pipe in &self.pipes {
            let _ = fs::remove_file(pipe);
        }
        Ok(self.output)
    }
}

/// Counts one process's instructions.
struct Counter(Perf);

impl Counter {
    fn start(process: u32, directory: &Path) -> Result<Self> {
        let output = directory.join(format!("{process}.count"));
        let process = process.to_string();
        // On a processor with two kinds of core perf counts on each apart, and
        // without this makes each count stand for all of the time.
        let arguments = [
            "stat",
            "--no-scale",
            "-x",
            ";",
            "-e",
            "instructions:u",
            "-p",
            &process,
        ];
        Perf::start(&arguments, output).map(Self)
    }

    fn stop(self) -> Result<u64> {
        let output = self.0.stop()?;
        let text = fs::read_to_string(&output)?;
        let _ = fs::remove_file(&output);
        // One line for each kind of core. A process that never ran was
        // "<not counted>".
        let counts: Vec<u64> = text
            .lines()
            .filter(|line| line.contains("instructions"))
            .filter_map(|line| match line.split(';').next()? {
                "<not counted>" => Some(0),
                count => count.parse().ok(),
            })
            .collect();
        if counts.is_empty() {
            bail!("perf counted nothing: {text}");
        }
        Ok(counts.iter().sum())
    }
}

/// The time the GPU has worked for a process, in nanoseconds: what the kernel
/// says in `/proc/<PID>/fdinfo` (drm-usage-stats).
fn gpu_time(process: u32) -> Option<u64> {
    // Files of the same client say the same.
    let mut clients = BTreeMap::new();
    for file in fs::read_dir(format!("/proc/{process}/fdinfo")).ok()? {
        let Ok(text) = fs::read_to_string(file.ok()?.path()) else {
            continue;
        };
        if let Some((client, time)) = client_gpu_time(&text) {
            clients.insert(client, time);
        }
    }
    (!clients.is_empty()).then(|| clients.values().sum())
}

/// A DRM client's number and the time of all its engines.
fn client_gpu_time(fdinfo: &str) -> Option<(u64, u64)> {
    let fields = || fdinfo.lines().filter_map(|line| line.split_once(':'));
    let (_, client) = fields().find(|(name, _)| *name == "drm-client-id")?;
    let times: Vec<u64> = fields()
        .filter(|(name, _)| name.starts_with("drm-engine-"))
        .filter_map(|(_, value)| value.trim().strip_suffix(" ns")?.parse().ok())
        .collect();
    if times.is_empty() {
        return None;
    }
    Some((client.trim().parse().ok()?, times.iter().sum()))
}

fn frames(session: &Session) -> Result<BTreeMap<String, Surface>> {
    let text = session.gniri_msg(&["debug", "frames"])?;
    serde_json::from_str(&text).context("reading the shell's frames")
}

fn measure(stage: &mut Stage, scenario: &Scenario, directory: &Path) -> Result<Cost> {
    let niri = stage.session.niri_pid()?;
    let processes = [stage.session.gniri_pid(), niri];
    frames(&stage.session)?;
    let [gniri, niri] = processes.map(|process| Counter::start(process, directory));
    let (gniri, niri) = (gniri?, niri?);
    let gpu_before = processes.map(gpu_time);
    (scenario.round)(stage)?;
    let gpu_after = processes.map(gpu_time);
    let (gniri, niri) = (gniri.stop()?, niri.stop()?);
    let gpu = |process: usize| gpu_after[process]?.checked_sub(gpu_before[process]?);
    Ok(Cost {
        gniri,
        niri,
        gniri_gpu: gpu(0),
        niri_gpu: gpu(1),
        surfaces: frames(&stage.session)?,
    })
}

fn start(scenario: &Scenario) -> Result<Stage> {
    let scene = Scene::load(scenario.scene)?.moving();
    let name = format!("bench-{}", scenario.name);
    let session = Session::start(&SessionOptions {
        name: name.clone(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(
            Some(&scene.write_fixture(&name, None)?),
            Some(check::WALLPAPER),
        ),
    })?;
    scene.play(&session)?;
    session.settle()?;
    let (width, height) = check::output_size(&session)?;
    let pointer = Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut stage = Stage { session, pointer };
    (scenario.prepare)(&mut stage)?;
    Ok(stage)
}

/// Where the shell's main thread spends one round.
fn record(scenario: &Scenario, directory: &Path) -> Result<PathBuf> {
    let mut stage = start(scenario)?;
    (scenario.round)(&mut stage)?;
    let thread = stage.session.gniri_pid().to_string();
    // User space alone, which needs no privileges.
    let arguments = [
        "record",
        "-F",
        "997",
        "-e",
        "task-clock:u",
        "--call-graph",
        "dwarf,24576",
        "--user-callchains",
        "-t",
        &thread,
    ];
    let perf = Perf::start(
        &arguments,
        directory.join(format!("{}.perf", scenario.name)),
    )?;
    (scenario.round)(&mut stage)?;
    let output = perf.stop()?;
    stage.session.quit()?;
    Ok(output)
}

fn run_scenario(scenario: &Scenario, directory: &Path) -> Result<Cost> {
    let mut stage = start(scenario)?;
    // What is only made once is made here.
    (scenario.round)(&mut stage)?;
    let mut rounds = (0..ROUNDS)
        .map(|_| measure(&mut stage, scenario, directory))
        .collect::<Result<Vec<_>>>()?;
    stage.session.quit()?;
    rounds.sort_by_key(|cost| cost.gniri);
    Ok(rounds.swap_remove(ROUNDS / 2))
}

fn change(now: u64, before: Option<u64>) -> String {
    match before {
        Some(before) if before > 0 => {
            format!("{:+.0}%", (now as f64 / before as f64 - 1.0) * 100.0)
        }
        _ => String::new(),
    }
}

fn print(name: &str, cost: &Cost, before: Option<&Cost>) {
    println!(
        "{name:<24} gniri {:>8.1}M {:>5}  niri {:>8.1}M {:>5}",
        cost.gniri as f64 / 1e6,
        change(cost.gniri, before.map(|cost| cost.gniri)),
        cost.niri as f64 / 1e6,
        change(cost.niri, before.map(|cost| cost.niri)),
    );
    if let (Some(gniri), Some(niri)) = (cost.gniri_gpu, cost.niri_gpu) {
        println!(
            "    {:<20} gniri {:>7.1} ms {:>5}  niri {:>7.1} ms {:>5}",
            "GPU",
            gniri as f64 / 1e6,
            change(gniri, before.and_then(|cost| cost.gniri_gpu)),
            niri as f64 / 1e6,
            change(niri, before.and_then(|cost| cost.niri_gpu)),
        );
    }
    for (surface, drawn) in &cost.surfaces {
        let before = before.and_then(|cost| cost.surfaces.get(surface));
        let each = |total: u64| total as f64 / f64::from(drawn.frames.max(1)) / 1000.0;
        println!(
            "    {surface:<20} {:>5} frames {:>5}  layout {:>5.2} ms  paint {:>5.2} ms  longest {:>5.1} ms",
            drawn.frames,
            change(
                u64::from(drawn.frames),
                before.map(|drawn| u64::from(drawn.frames))
            ),
            each(drawn.layout),
            each(drawn.paint),
            drawn.longest as f64 / 1000.0,
        );
    }
}

pub fn run(options: &Options) -> Result<bool> {
    session::build_for_release();
    let chosen: Vec<&Scenario> = SCENARIOS
        .iter()
        .filter(|scenario| {
            options.scenarios.is_empty()
                || options
                    .scenarios
                    .iter()
                    .any(|prefix| scenario.name.starts_with(prefix.as_str()))
        })
        .collect();
    if chosen.is_empty() {
        let names: Vec<&str> = SCENARIOS.iter().map(|scenario| scenario.name).collect();
        bail!("no such scenario; there are {}", names.join(", "));
    }
    let directory = session::visual_dir()?.join("bench");
    fs::create_dir_all(&directory)?;
    let kept = |name: &str| directory.join(format!("{name}.json"));

    if options.record {
        for scenario in chosen {
            println!("{}", record(scenario, &directory)?.display());
        }
        return Ok(true);
    }

    let before: Results = match &options.against {
        Some(name) => {
            let path = kept(name);
            let text =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            serde_json::from_str(&text)?
        }
        None => Results::new(),
    };
    let mut results = Results::new();
    let mut complete = true;
    for scenario in chosen {
        match run_scenario(scenario, &directory) {
            Ok(cost) => {
                print(scenario.name, &cost, before.get(scenario.name));
                results.insert(scenario.name.to_owned(), cost);
            }
            Err(error) => {
                println!("{:<24} FAILED: {error:#}", scenario.name);
                complete = false;
            }
        }
    }
    if let Some(name) = &options.save {
        let path = kept(name);
        // What was not run this time is kept.
        let mut all: Results = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        all.extend(results);
        fs::write(&path, serde_json::to_string_pretty(&all)?)?;
        println!("{}", path.display());
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clients_gpu_time_is_that_of_all_its_engines() {
        let fdinfo = "pos:\t0\ndrm-driver:\ti915\ndrm-client-id:\t19\n\
                      drm-engine-render:\t4617 ns\ndrm-engine-copy:\t83 ns\n\
                      drm-engine-capacity-video:\t2\n";
        assert_eq!(client_gpu_time(fdinfo), Some((19, 4700)));
    }

    #[test]
    fn other_files_have_no_gpu_time() {
        assert_eq!(client_gpu_time("pos:\t0\nflags:\t02\n"), None);
        assert_eq!(
            client_gpu_time("drm-client-id:\t3\ndrm-cycles-rcs:\t12\n"),
            None
        );
    }
}
