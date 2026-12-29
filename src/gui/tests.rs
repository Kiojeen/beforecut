//! Drives the real window, but without a screen: it is drawn into memory.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use beforecut::fetch::{self, Step};
use beforecut::project::{Caches, Project};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, PhysicalSize, VecModel};

use crate::app::{App, Planner};
use crate::view::upright;
use crate::{Card, MainWindow, Mark, Page, Palette, Panel, Part, PlanLine};

struct Memory(Rc<MinimalSoftwareWindow>, Instant);

impl Platform for Memory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.1.elapsed()
    }
}

struct Stage {
    ui: MainWindow,
    app: Rc<App>,
    root: PathBuf,
    _temp: tempfile::TempDir,
}

impl Stage {
    fn new(planner: Planner) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        // One for each thread, and each test has its own thread.
        slint::platform::set_platform(Box::new(Memory(window.clone(), Instant::now()))).unwrap();
        let ui = MainWindow::new().unwrap();
        window.set_size(PhysicalSize::new(1040, 720));
        ui.show().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = beforecut::run::plain(&temp.path().canonicalize().unwrap());
        fs::create_dir(root.join("projects")).unwrap();
        ui.set_folder(root.join("projects").to_str().unwrap().into());
        let sub = |n: &str| root.join("caches").join(n);
        let caches = Caches { cargo_home: sub("cargo"), npm: sub("npm"), bun: sub("bun"), gradle: sub("gradle"), targets: vec![] };
        let app = App::new(&ui, move || Some(caches.clone()), planner);
        Self { ui, app, root, _temp: temp }
    }

    fn put(&self, file: &str, text: &str) {
        write(&self.root.join("projects").join(file), text);
    }

    fn wait(&self, done: impl Fn(&MainWindow) -> bool) {
        let start = Instant::now();
        while !done(&self.ui) {
            assert!(start.elapsed() < Duration::from_secs(30), "it never happened");
            std::thread::sleep(Duration::from_millis(5));
            slint::platform::update_timers_and_animations();
        }
    }

    fn check(&self) {
        self.ui.invoke_check();
        self.wait(|ui| ui.get_page() != Page::Checking);
    }

    fn ask(&self, all: bool) {
        self.ui.invoke_ask(all);
        self.wait(|ui| ui.get_plan().row_count() > 0);
    }

    fn fetch(&self) {
        self.ui.invoke_fetch();
        self.wait(|ui| !ui.get_running());
    }

    fn press(&self, key: impl Into<slint::SharedString>) {
        // Drawing first, as only then are new parts of the window there.
        let text = key.into();
        self.ui.window().take_snapshot().unwrap();
        self.ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        self.ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        self.ui.window().take_snapshot().unwrap();
    }

    /// The cards of a column: 0 is missing, 1 unsure and 2 ready.
    fn cards(&self, column: usize) -> Vec<Card> {
        self.ui.get_columns().row_data(column).unwrap().iter().collect()
    }

    fn names(&self) -> [Vec<String>; 3] {
        [0, 1, 2].map(|c| self.cards(c).iter().map(|c| c.name.replace('\u{200e}', "")).collect())
    }

    /// What the cards of a column say.
    fn reasons(&self, column: usize) -> Vec<String> {
        self.cards(column).iter().map(|c| c.reason.to_string()).collect()
    }

    fn output(&self) -> String {
        self.ui.get_output().iter().map(|l| format!("{l}\n")).collect()
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The real commands to look at, but what runs is the script `fake` in the project.
fn fake(p: &Project, caches: &Caches) -> anyhow::Result<Vec<Step>> {
    let mut steps = fetch::steps(p, caches)?;
    for s in &mut steps {
        let mut c = if cfg!(windows) { Command::new(p.dir.join("fake.cmd")) } else { Command::new("sh") };
        if !cfg!(windows) {
            c.arg("fake.sh");
        }
        c.current_dir(&p.dir);
        s.command = Ok(c);
    }
    Ok(steps)
}

fn nothing(_: &Project, _: &Caches) -> anyhow::Result<Vec<Step>> {
    panic!("nothing should be planned")
}

const INSTALLS: (&str, &str) = (
    "@echo off\r\ntype say.txt\r\nmkdir node_modules\\.pnpm\r\ncopy pnpm-lock.yaml node_modules\\.pnpm\\lock.yaml >nul\r\n",
    "cat say.txt; mkdir -p node_modules/.pnpm; cp pnpm-lock.yaml node_modules/.pnpm/lock.yaml",
);
const FAILS: (&str, &str) = ("@echo off\r\ntype say.txt\r\nexit /b 7\r\n", "cat say.txt; exit 7");
const WAITS: (&str, &str) = ("@echo off\r\ntype say.txt\r\n%SystemRoot%\\System32\\ping.exe -n 60 127.0.0.1 >nul\r\n", "cat say.txt; sleep 60");

fn pnpm(s: &Stage, name: &str, script: (&str, &str), says: &str) {
    s.put(&format!("{name}/pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");
    s.put(&format!("{name}/fake.cmd"), script.0);
    s.put(&format!("{name}/fake.sh"), script.1);
    s.put(&format!("{name}/say.txt"), says);
}

fn gradle(s: &Stage, name: &str, version: &str) {
    s.put(&format!("{name}/gradle/wrapper/gradle-wrapper.properties"), &format!("distributionUrl=https\\://services.gradle.org/distributions/gradle-{version}-bin.zip\n"));
}

#[test]
fn projects_stand_in_three_columns_and_the_keys_walk_through_them() {
    let s = Stage::new(nothing);
    s.put("empty/package-lock.json", r#"{"packages":{}}"#);
    s.put("work/shop/package-lock.json", r#"{"packages":{"node_modules/a":{"version":"1.0.0"}}}"#);
    s.put("متجر/yarn.lock", "");
    s.put("متجر/node_modules/x", "");
    s.put("نحو/yarn.lock", "");
    s.put("نحو/node_modules/x", "");
    s.check();
    assert_eq!(s.ui.get_page(), Page::Board);
    let shop = Path::new("work").join("shop").display().to_string();
    assert_eq!(s.names(), [vec![shop], vec!["متجر".into(), "نحو".into()], vec!["empty".into()]]);
    assert_eq!((s.ui.get_missing(), s.ui.get_notice().as_str(), s.ui.get_panel()), (1, "", Panel::None));
    assert_eq!(s.reasons(1)[0], "installed, but not checked");
    let at = |column, row| assert_eq!((s.ui.get_chosen_column(), s.ui.get_chosen_row(), s.ui.get_panel()), (column, row, Panel::Details));
    // The first key goes to the first card, whichever it is.
    s.press(Key::DownArrow);
    at(0, 0);
    assert!(s.ui.get_chosen_path().ends_with("shop") && s.ui.get_chosen_missing());
    assert_eq!(s.ui.get_chosen_reason(), "Missing: a@1.0.0");
    s.press(Key::RightArrow);
    s.press(Key::End);
    at(1, 1);
    assert!(s.ui.get_chosen_reason().contains("cannot check yarn.lock") && !s.ui.get_chosen_missing());
    // Enter downloads, and there is nothing to download here.
    s.press(Key::Return);
    at(1, 1);
    s.press(Key::RightArrow);
    at(2, 0);
    s.press(Key::RightArrow);
    at(2, 0);
    s.press(Key::Escape);
    assert_eq!((s.ui.get_chosen_column(), s.ui.get_panel()), (-1, Panel::None));
}

#[test]
fn a_card_is_clicked_in_a_wide_and_in_a_narrow_window() {
    let s = Stage::new(nothing);
    s.put("empty/package-lock.json", r#"{"packages":{}}"#);
    pnpm(&s, "shop", FAILS, "");
    s.check();
    let click = |x: f32, y: f32| {
        s.ui.window().take_snapshot().unwrap();
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
            s.ui.window().dispatch_event(event);
        }
        s.ui.window().take_snapshot().unwrap();
    };
    click(850.0, 125.0);
    assert_eq!((s.ui.get_chosen_column(), s.ui.get_chosen_name().as_str()), (2, "empty"));
    s.ui.invoke_leave();
    // Here only one column fits, and the others are one click away.
    s.ui.window().set_size(PhysicalSize::new(540, 720));
    s.ui.set_seen(0);
    click(270.0, 135.0);
    assert_eq!((s.ui.get_chosen_column(), s.ui.get_chosen_name().as_str()), (0, "shop"));
    click(450.0, 80.0);
    assert_eq!(s.ui.get_seen(), 2);
    click(270.0, 135.0);
    assert_eq!((s.ui.get_chosen_column(), s.ui.get_chosen_name().as_str()), (2, "empty"));
}

#[test]
fn hundreds_of_projects_are_quick() {
    let s = Stage::new(nothing);
    for n in 0..600 {
        s.put(&format!("p{n:03}/yarn.lock"), "");
    }
    s.check();
    assert_eq!(s.cards(0).len(), 600);
    let start = Instant::now();
    s.press(Key::End);
    s.press(Key::End);
    assert_eq!((s.ui.get_chosen_row(), s.ui.get_chosen_name().as_str()), (599, "p599"));
    // Only the cards in sight are drawn. All of them would take many seconds here.
    assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
}

#[test]
fn commands_are_shown_first_and_run_only_after_a_yes() {
    let s = Stage::new(fake);
    pnpm(&s, "متجر الكتب", INSTALLS, "Packages: +1\nDone\n");
    let log = s.root.join("projects/متجر الكتب/node_modules");
    s.check();
    s.press(Key::DownArrow);
    s.press(Key::Return);
    s.wait(|ui| ui.get_can_run());
    let plan: Vec<PlanLine> = s.ui.get_plan().iter().collect();
    assert_eq!((plan[0].part, plan[1].part), (Part::Folder, Part::Command));
    assert!(plan[0].text.contains("متجر الكتب"));
    assert_eq!(plan[1].text, "pnpm install --frozen-lockfile --ignore-scripts");
    // Escape, and the button that has the focus first, both leave everything as it is.
    s.press(Key::Escape);
    assert!(s.ui.get_panel() == Panel::Details && !log.exists());
    s.press(Key::Return);
    s.wait(|ui| ui.get_can_run());
    s.press(Key::Return);
    assert!(s.ui.get_panel() == Panel::Details && !log.exists() && !s.ui.get_running());

    s.press(Key::Return);
    s.wait(|ui| ui.get_can_run());
    s.press(Key::Tab);
    s.press(Key::Return);
    s.wait(|ui| ui.get_panel() == Panel::Output && !ui.get_running());
    // The card moved over without a new check of everything.
    assert_eq!(s.names(), [vec![], vec![], vec!["متجر الكتب".to_string()]]);
    assert_eq!((s.reasons(2), s.ui.get_progress().as_str()), (vec!["Ready now".to_string()], "Everything was downloaded"));
    assert!(s.output().contains("> pnpm install --frozen-lockfile --ignore-scripts\nPackages: +1\nDone\n= Ready now\n"), "{}", s.output());
    assert_eq!(s.ui.get_missing(), 0);
}

#[test]
fn a_failure_is_reported_and_the_next_project_still_runs() {
    let s = Stage::new(fake);
    pnpm(&s, "a", FAILS, "no space left\n");
    pnpm(&s, "b", INSTALLS, "");
    s.check();
    s.ask(true);
    s.fetch();
    assert_eq!((s.reasons(0), s.cards(0)[0].mark), (vec!["Failed: pnpm ended with error 7".to_string()], Mark::Bad));
    assert_eq!((s.names()[2].clone(), s.reasons(2)), (vec!["b".to_string()], vec!["Ready now".to_string()]));
    assert_eq!((s.ui.get_progress().as_str(), s.ui.get_missing()), ("1 of 2 projects downloaded", 1));
    assert!(s.output().contains("no space left"));
    // The details say both what went wrong and what is still missing.
    s.ui.invoke_choose(0, 0);
    assert_eq!(s.ui.get_chosen_reason(), "Failed: pnpm ended with error 7\nMissing: packages are not installed");
}

#[test]
fn a_download_can_be_cancelled_and_the_rest_never_starts() {
    let s = Stage::new(fake);
    pnpm(&s, "a", WAITS, "started\n");
    pnpm(&s, "b", INSTALLS, "");
    s.check();
    s.ask(true);
    s.ui.invoke_fetch();
    s.wait(|ui| ui.get_output().iter().any(|l| l == "started"));
    let start = Instant::now();
    s.ui.invoke_stop();
    s.wait(|ui| !ui.get_running());
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(s.reasons(0), ["Cancelled", "Not started"]);
    assert!(!s.root.join("projects/b/node_modules").exists());
    assert_eq!(s.ui.get_progress(), "Cancelled. No project was finished");
    // Closing the window in the middle of the next one stops it too.
    s.ui.invoke_leave();
    s.ask(true);
    s.ui.invoke_fetch();
    let start = Instant::now();
    s.app.finish();
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_gradle_wrapper_is_run_for_real_and_a_missing_one_is_explained() {
    let s = Stage::new(fetch::steps);
    gradle(&s, "with", "9.0");
    gradle(&s, "without", "9.0");
    let done = s.root.join("caches/gradle/wrapper/dists/gradle-9.0-bin/abc");
    let ok = done.join("gradle-9.0-bin.zip.ok");
    fs::create_dir_all(&done).unwrap();
    if cfg!(windows) {
        s.put("with/gradlew.bat", &format!("@echo Gradle 9.0 %*\r\n@echo.>\"{}\"\r\n", ok.display()));
    } else {
        s.put("with/gradlew", &format!("#!/bin/sh\necho Gradle 9.0 \"$@\"\n: >'{}'\n", ok.display()));
        #[cfg(unix)]
        fs::set_permissions(s.root.join("projects/with/gradlew"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    s.check();
    s.ask(true);
    let trouble: Vec<_> = s.ui.get_plan().iter().filter(|l| l.part == Part::Trouble).map(|l| l.text.to_string()).collect();
    assert!(trouble.len() == 1 && trouble[0].contains("this project has no gradlew"), "{trouble:?}");
    s.fetch();
    assert!(s.output().contains("Gradle 9.0 --version"), "{}", s.output());
    let first = &s.cards(1)[0];
    assert!((first.name.as_str(), first.mark) == ("with", Mark::Good) && first.reason.starts_with("Downloaded. gradle-9.0-bin is here."), "{first:?}");
    // What to do next, without naming a command that only works on Linux.
    assert_eq!(first.reason.contains("beforecut prove"), cfg!(target_os = "linux"));
    assert!(first.reason.contains("--offline assemble"));
    assert!(s.reasons(1)[1].starts_with("Failed: this project has no gradlew"), "{:?}", s.reasons(1));
}

#[test]
fn empty_and_wrong_folders_and_a_cancelled_check_say_so() {
    let s = Stage::new(nothing);
    s.check();
    assert_eq!((s.ui.get_page(), s.ui.get_headline().as_str()), (Page::Empty, "No projects found"));
    pnpm(&s, "a", FAILS, "");
    s.ui.invoke_check();
    s.ui.invoke_stop();
    s.wait(|ui| ui.get_page() != Page::Checking);
    let says = if s.ui.get_page() == Page::Board { s.ui.get_notice() } else { s.ui.get_headline() };
    assert!(says.starts_with("Cancelled"), "{says}");
    for bad in ["", "no such folder"] {
        s.ui.set_folder(bad.into());
        s.check();
        assert!(s.ui.get_page() == Page::Failed && !s.ui.get_note().is_empty());
    }
}

/// Draws every page with made-up projects. The pictures are only kept when BEFORECUT_SHOTS or BEFORECUT_DOCS names a folder.
#[test]
fn every_page_can_be_drawn_in_light_and_dark() {
    let s = Stage::new(fake);
    s.put("docs-site/package-lock.json", r#"{"packages":{
        "node_modules/astro":{"version":"5.1.1","resolved":"https://registry.npmjs.org/astro/-/astro-5.1.1.tgz"},
        "node_modules/marked":{"version":"15.0.4","resolved":"https://registry.npmjs.org/marked/-/marked-15.0.4.tgz"},
        "node_modules/shiki":{"version":"1.24.4","resolved":"https://registry.npmjs.org/shiki/-/shiki-1.24.4.tgz"}}}"#);
    s.put("docs-site/fake.cmd", FAILS.0);
    s.put("docs-site/fake.sh", FAILS.1);
    s.put("docs-site/say.txt", "npm error code ENOSPC\nnpm error nospc There is not enough space on the disk.\n");
    pnpm(&s, "invoice tool", INSTALLS, "Lockfile is up to date, resolution step is skipped\nProgress: resolved 214, reused 0, downloaded 214, added 214, done\nDone in 6.2s\n");
    pnpm(&s, "متجر الكتب", WAITS, "Lockfile is up to date, resolution step is skipped\nProgress: resolved 96, reused 31, downloaded 12, added 0\n");
    gradle(&s, "تطبيق الطقس", "9.0");
    write(&s.root.join("caches/gradle/wrapper/dists/gradle-9.0-bin/abc/gradle-9.0-bin.zip.ok"), "");
    s.put("تقارير المبيعات 2024/package-lock.json", r#"{"packages":{}}"#);
    s.put("notes/package-lock.json", r#"{"packages":{}}"#);
    s.put("old/blog/yarn.lock", "");
    s.put("old/blog/node_modules/x", "");
    s.put("photo-sorter/Cargo.toml", "[package]\nname='photo-sorter'\nversion='0.1.0'\nedition='2021'\n");
    s.put("photo-sorter/src/main.rs", "fn main() {}");
    s.put("photo-sorter/Cargo.lock", "version = 4\n\n[[package]]\nname = \"photo-sorter\"\nversion = \"0.1.0\"\n");

    // The folder of the test has no name worth showing.
    let real = s.root.join("projects").to_str().unwrap().to_string();
    let tidy = |t: &str| upright(&t.replace('\u{200e}', "").replace(&real, r"C:\Users\me\Projects"));
    let plain = |s: &Stage| {
        s.ui.set_folder(tidy(&s.ui.get_folder()).into());
        s.ui.set_chosen_path(tidy(&s.ui.get_chosen_path()).into());
        let plan: VecModel<PlanLine> = s.ui.get_plan().iter().map(|l| PlanLine { text: tidy(&l.text).into(), ..l }).collect();
        s.ui.set_plan(Rc::new(plan).into());
        let output = s.ui.get_output();
        (0..output.row_count()).for_each(|i| output.set_row_data(i, tidy(&output.row_data(i).unwrap()).into()));
    };
    let folder = |name| std::env::var_os(name).map(PathBuf::from);
    let (shots, docs) = (folder("BEFORECUT_SHOTS"), folder("BEFORECUT_DOCS"));
    let picture = |to: Option<PathBuf>| {
        // Colours fade when they change.
        s.ui.window().take_snapshot().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        slint::platform::update_timers_and_animations();
        let picture = s.ui.window().take_snapshot().unwrap();
        assert!(picture.as_bytes().chunks(4).any(|p| p != &picture.as_bytes()[..4]), "empty");
        let Some(to) = to else { return };
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        let mut png = png::Encoder::new(File::create(to).unwrap(), picture.width(), picture.height());
        png.set_color(png::ColorType::Rgb);
        png.set_compression(png::Compression::High);
        let rgb: Vec<u8> = picture.as_bytes().chunks(4).flat_map(|p| &p[..3]).copied().collect();
        png.write_header().unwrap().write_image_data(&rgb).unwrap();
    };
    let draw = |name: &str, for_docs: Option<(&str, u32)>| {
        for (scheme, end) in [(ColorScheme::Light, "light"), (ColorScheme::Dark, "dark")] {
            s.ui.global::<Palette>().set_color_scheme(scheme);
            picture(shots.as_ref().map(|d| d.join(format!("{name}-{end}.png"))));
            // Smaller and with twice the pixels, so it can still be read in the narrow column of a README.
            if let (Some(docs), Some((title, height))) = (&docs, for_docs) {
                s.ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
                s.ui.window().set_size(PhysicalSize::new(1560, 2 * height));
                picture(Some(docs.join(format!("{title}-{end}.png"))));
                s.ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
                s.ui.window().set_size(PhysicalSize::new(1040, 720));
            }
        }
    };
    let folder = s.ui.get_folder();
    s.ui.set_folder("".into());
    draw("1-start", None);
    s.ui.set_folder(folder.clone());
    s.check();
    plain(&s);
    draw("2-board", Some(("board", 470)));
    s.ui.window().set_size(PhysicalSize::new(560, 720));
    picture(shots.as_ref().map(|d| d.join("2-board-narrow-dark.png")));
    s.ui.window().set_size(PhysicalSize::new(1040, 720));
    // The project that beforecut is not sure about, with the longest reason.
    s.ui.invoke_choose(1, 1);
    s.ui.invoke_focus_board();
    plain(&s);
    draw("3-details", None);
    s.ask(true);
    s.wait(|ui| ui.get_can_run());
    plain(&s);
    draw("4-commands", Some(("commands", 680)));
    s.ui.invoke_fetch();
    s.wait(|ui| ui.get_output().iter().any(|l| l.contains("downloaded 12")));
    plain(&s);
    draw("5-downloading", None);
    s.ui.invoke_stop();
    s.wait(|ui| !ui.get_running());
    plain(&s);
    draw("6-cancelled", None);
    s.ui.set_folder(folder);
    s.root.join("projects").read_dir().unwrap().for_each(|d| fs::remove_dir_all(d.unwrap().path()).unwrap());
    s.check();
    plain(&s);
    draw("7-nothing-found", None);
    s.ui.set_folder(r"D:\Projects".into());
    s.check();
    draw("8-failed", None);
    s.ui.set_page(Page::Checking);
    s.ui.set_headline("Checking the projects…".into());
    s.ui.set_note("5 of 8".into());
    s.ui.set_done(0.62);
    draw("0-checking", None);
    s.ui.set_about(true);
    draw("9-about", None);
}
