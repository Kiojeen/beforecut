//! Joins the window to the check and the downloads. Both run on their own thread, so the window stays awake.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, bail};
use beforecut::fetch::Step;
use beforecut::project::{Caches, Found, Kind, Progress, Project, Status, check_until, drop_leftovers, find_until};
use beforecut::run::{self, Cancel};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::view::{self, Fate, Note, upright};
use crate::{Card, MainWindow, Mark, Page, Panel, PlanLine};

/// Works out the commands for a project. Only tests use another one than the library's.
pub type Planner = fn(&Project, &Caches) -> anyhow::Result<Vec<Step>>;

struct Planned {
    /// Its place in the list of projects.
    index: usize,
    project: Project,
    steps: Vec<Step>,
    trouble: Option<String>,
}

/// What the other thread has to say.
enum News {
    Found(anyhow::Result<(PathBuf, Found, Caches)>),
    Planned(Vec<Planned>),
    Started(usize),
    Line(String),
    Checking(usize),
    Ended(usize, Fate),
}

/// Projects move between columns and leftovers go away, so a place in a list does not say which one it is.
type Key = (PathBuf, Kind);

fn key(p: &Project) -> Key {
    (p.dir.clone(), p.kind)
}

struct Job {
    cancel: Cancel,
    news: Receiver<News>,
    /// Only the newest one counts.
    progress: Arc<Mutex<Option<Progress>>>,
    worker: JoinHandle<()>,
}

pub struct App {
    ui: slint::Weak<MainWindow>,
    /// The cards that are missing something, unsure and ready.
    columns: [Rc<VecModel<Card>>; 3],
    output: Rc<VecModel<SharedString>>,
    root: RefCell<PathBuf>,
    found: RefCell<Found>,
    /// Which project each card stands for.
    shown: RefCell<[Vec<usize>; 3]>,
    chosen: RefCell<Option<Key>>,
    /// How downloads went, for the cards.
    notes: RefCell<HashMap<Key, Note>>,
    caches: RefCell<Option<Caches>>,
    plan: RefCell<Vec<Planned>>,
    /// The projects of the last download, and how each one ended.
    fates: RefCell<Vec<(usize, Option<Fate>)>>,
    job: RefCell<Option<Job>>,
    timer: Timer,
    make_caches: Box<dyn Fn() -> Option<Caches>>,
    planner: Planner,
}

/// More output than this is not kept. Nobody reads it, and it would only fill the memory.
const MOST_LINES: usize = 5000;

impl App {
    pub fn new(ui: &MainWindow, make_caches: impl Fn() -> Option<Caches> + 'static, planner: Planner) -> Rc<Self> {
        let app = Rc::new(Self {
            ui: ui.as_weak(),
            columns: Default::default(),
            output: Default::default(),
            root: Default::default(),
            found: Default::default(),
            shown: Default::default(),
            chosen: Default::default(),
            notes: Default::default(),
            caches: Default::default(),
            plan: Default::default(),
            fates: Default::default(),
            job: Default::default(),
            timer: Timer::default(),
            make_caches: Box::new(make_caches),
            planner,
        });
        let columns: Vec<ModelRc<Card>> = app.columns.iter().map(|c| c.clone().into()).collect();
        ui.set_columns(Rc::new(VecModel::from(columns)).into());
        ui.set_output(app.output.clone().into());
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        ui.set_mono(if cfg!(windows) { "Consolas" } else if cfg!(target_os = "macos") { "Menlo" } else { "monospace" }.into());
        ui.set_headline("Which projects still build when the internet goes off?".into());
        ui.set_note("Choose the folder your projects are in. beforecut tells you what each one is missing, while you can still download it. This part is offline and changes nothing.".into());
        ui.on_browse(app.on(Self::browse));
        ui.on_check(app.on(Self::check));
        ui.on_stop(app.on(Self::stop));
        ui.on_leave(app.on(Self::close));
        ui.on_show_in_folder(app.on(Self::show_in_folder));
        ui.on_fetch(app.on(Self::fetch));
        let a = app.clone();
        ui.on_choose(move |column, row| a.choose(column as usize, row as usize));
        let a = app.clone();
        ui.on_move(move |columns, rows| a.go(columns, rows));
        let a = app.clone();
        ui.on_ask(move |all| a.ask(all));
        app
    }

    fn on(self: &Rc<Self>, what: fn(&Rc<Self>)) -> impl FnMut() + 'static {
        let app = self.clone();
        move || what(&app)
    }

    fn ui(&self) -> MainWindow {
        self.ui.upgrade().expect("the window is there as long as it calls")
    }

    fn browse(self: &Rc<Self>) {
        let ui = self.ui();
        let mut dialog = rfd::FileDialog::new().set_title("The folder your projects are in").set_parent(&ui.window().window_handle());
        let now = PathBuf::from(ui.get_folder().trim());
        if now.is_dir() {
            dialog = dialog.set_directory(now);
        }
        if let Some(dir) = dialog.pick_folder() {
            ui.set_folder(dir.to_string_lossy().as_ref().into());
            // It only looks, so there is no need to ask for another click.
            self.check();
        }
    }

    /// Runs `work` on its own thread and follows it.
    fn start(self: &Rc<Self>, work: impl FnOnce(&Cancel, &Sender<News>, &Mutex<Option<Progress>>) + Send + 'static) {
        let (cancel, progress) = (Cancel::default(), Arc::<Mutex<Option<Progress>>>::default());
        let (send, news) = mpsc::channel();
        let (c, p) = (cancel.clone(), progress.clone());
        let worker = thread::spawn(move || work(&c, &send, &p));
        *self.job.borrow_mut() = Some(Job { cancel, news, progress, worker });
        self.ui().set_stopping(false);
        let app = self.clone();
        self.timer.start(TimerMode::Repeated, Duration::from_millis(60), move || app.look());
    }

    fn check(self: &Rc<Self>) {
        if self.job.borrow().is_some() {
            return;
        }
        let ui = self.ui();
        let dir = ui.get_folder().trim().to_string();
        let caches = (self.make_caches)();
        ui.set_page(Page::Checking);
        ui.set_panel(Panel::None);
        ui.set_headline("Looking for projects…".into());
        ui.set_note("".into());
        ui.set_done(-1.0);
        self.start(move |cancel, send, progress| {
            let search = || {
                if dir.is_empty() {
                    bail!("Choose a folder first.");
                }
                let root = run::full(Path::new(&dir)).with_context(|| format!("Cannot open {}", upright(&dir)))?;
                if !root.is_dir() {
                    bail!("{} is not a folder.", upright(&dir));
                }
                let caches = caches.context("Cannot find your home folder.")?;
                let found = find_until(std::slice::from_ref(&root), &caches, Some(cancel), &|p| *progress.lock().unwrap() = Some(p));
                Ok((root, found, caches))
            };
            let _ = send.send(News::Found(search()));
        });
    }

    /// Works out what would run and shows it. Nothing runs before the answer.
    fn ask(self: &Rc<Self>, all: bool) {
        if self.job.borrow().is_some() {
            return;
        }
        let ui = self.ui();
        let Some(caches) = self.caches.borrow().clone() else { return };
        let wanted: Vec<(usize, Project)> = {
            let found = self.found.borrow();
            let chosen = self.chosen.borrow();
            let wanted = |p: &Project| matches!(p.status, Status::Missing(_)) && (all || Some(key(p)) == *chosen);
            found.projects.iter().enumerate().filter(|(_, p)| wanted(p)).map(|(i, p)| (i, p.clone())).collect()
        };
        let question = match &wanted[..] {
            [] => return,
            [(_, p)] => format!("Download what is missing for {}?", view::name(&p.dir)),
            many => format!("Download what is missing for {}?", view::projects(many.len())),
        };
        if all {
            *self.chosen.borrow_mut() = None;
            self.show_board();
        }
        self.plan.borrow_mut().clear();
        ui.set_question(question.into());
        ui.set_plan(Default::default());
        ui.set_can_run(false);
        ui.set_panel(Panel::Commands);
        let planner = self.planner;
        self.start(move |cancel, send, _| {
            let mut plan = Vec::new();
            for (index, project) in wanted {
                if cancel.is_cancelled() {
                    return;
                }
                let (steps, trouble) = match planner(&project, &caches) {
                    Ok(s) => (s, None),
                    Err(e) => (vec![], Some(format!("{e:#}"))),
                };
                plan.push(Planned { index, project, steps, trouble });
            }
            let _ = send.send(News::Planned(plan));
        });
    }

    /// Runs exactly the commands that were shown.
    fn fetch(self: &Rc<Self>) {
        if self.job.borrow().is_some() {
            return;
        }
        let plan = self.plan.take();
        let Some(caches) = self.caches.borrow().clone().filter(|_| !plan.is_empty()) else { return };
        let ui = self.ui();
        *self.notes.borrow_mut() = plan.iter().map(|p| (key(&p.project), Note::new(Mark::None, "Waiting"))).collect();
        *self.fates.borrow_mut() = plan.iter().map(|p| (p.index, None)).collect();
        self.output.set_vec(vec![]);
        *self.chosen.borrow_mut() = None;
        self.show_board();
        ui.set_running(true);
        ui.set_progress("Downloading…".into());
        ui.set_progress_note("".into());
        ui.set_done(0.0);
        ui.set_seen(0);
        ui.set_panel(Panel::Output);
        self.start(move |cancel, send, _| download(plan, &caches, cancel, send));
    }

    fn stop(self: &Rc<Self>) {
        if let Some(job) = &*self.job.borrow() {
            job.cancel.cancel();
            self.ui().set_stopping(true);
        }
    }

    /// Without a yes. A plan that is still being worked out has nobody waiting for it any more.
    fn drop_plan(&self) {
        if self.ui().get_panel() == Panel::Commands {
            if let Some(job) = &*self.job.borrow() {
                job.cancel.cancel();
            }
            self.over();
            self.plan.borrow_mut().clear();
        }
    }

    fn close(self: &Rc<Self>) {
        let ui = self.ui();
        if ui.get_running() {
            return;
        }
        let details = ui.get_panel() == Panel::Details;
        self.drop_plan();
        // From the commands or the output, back to the project they were for.
        if details || self.chosen.borrow().is_none() {
            *self.chosen.borrow_mut() = None;
            ui.set_panel(Panel::None);
        } else {
            ui.set_panel(Panel::Details);
        }
        self.show_board();
        ui.invoke_focus_board();
    }

    /// For when the window is closed. A download must not go on without it.
    pub fn finish(&self) {
        self.timer.stop();
        if let Some(job) = self.job.borrow_mut().take() {
            job.cancel.cancel();
            let _ = job.worker.join();
        }
    }

    fn over(&self) {
        self.timer.stop();
        *self.job.borrow_mut() = None;
        self.ui().set_stopping(false);
    }

    /// What did the other thread do since the last look?
    fn look(&self) {
        let ui = self.ui();
        let (mut news, mut ended) = (Vec::new(), false);
        if let Some(job) = &*self.job.borrow() {
            if let Some(p) = job.progress.lock().unwrap().take() {
                show_progress(&ui, p);
            }
            loop {
                match job.news.try_recv() {
                    Ok(n) => news.push(n),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        ended = true;
                        break;
                    }
                }
            }
        }
        let (mut lines, mut moved) = (Vec::new(), false);
        for n in news {
            match n {
                News::Line(l) => {
                    lines.push(upright(&l).into());
                    continue;
                }
                News::Found(found) => {
                    self.over();
                    return self.show_found(found);
                }
                News::Planned(plan) => {
                    self.over();
                    return self.show_plan(plan);
                }
                News::Started(i) => {
                    let name = self.set_note(i, |_| Note::new(Mark::Busy, "Downloading…"));
                    ui.set_progress(format!("Downloading {} of {}: {name}", i + 1, self.fates.borrow().len()).into());
                }
                News::Checking(i) => drop(self.set_note(i, |_| Note::new(Mark::Busy, "Checking again…"))),
                News::Ended(i, fate) => {
                    self.set_note(i, |p| fate.note(p));
                    let index = self.fates.borrow()[i].0;
                    if let Fate::Checked(status, _) = &fate {
                        self.found.borrow_mut().projects[index].status = status.clone();
                    }
                    self.fates.borrow_mut()[i].1 = Some(fate);
                    ui.set_done((i + 1) as f32 / self.fates.borrow().len() as f32);
                }
            }
            moved = true;
        }
        if moved {
            self.show_board();
        }
        self.add_output(&ui, lines);
        if ended {
            let running = ui.get_running();
            self.over();
            if running {
                self.show_end(&ui);
            } else {
                // The other thread is gone without an answer, which only a mistake in beforecut can do.
                self.show_found(Err(anyhow::anyhow!("The check stopped unexpectedly.")));
            }
        }
    }

    /// Changes what the card of a running download says. Returns the name of its project.
    fn set_note(&self, i: usize, note: impl FnOnce(&Project) -> Note) -> String {
        let (fates, found) = (self.fates.borrow(), self.found.borrow());
        let project = &found.projects[fates[i].0];
        self.notes.borrow_mut().insert(key(project), note(project));
        view::name(&project.dir)
    }

    fn add_output(&self, ui: &MainWindow, lines: Vec<SharedString>) {
        if lines.is_empty() {
            return;
        }
        let follow = ui.invoke_at_end();
        self.output.extend(lines);
        // In large bites, because each one moves the whole list.
        if self.output.row_count() > MOST_LINES + 500 {
            self.output.set_vec(self.output.iter().skip(self.output.row_count() - MOST_LINES).collect::<Vec<_>>());
        }
        if follow {
            ui.invoke_go_to_end();
        }
    }

    fn show_found(&self, found: anyhow::Result<(PathBuf, Found, Caches)>) {
        let ui = self.ui();
        match found {
            Ok((root, found, caches)) => {
                *self.root.borrow_mut() = root;
                *self.found.borrow_mut() = found;
                *self.caches.borrow_mut() = Some(caches);
                *self.chosen.borrow_mut() = None;
                self.notes.borrow_mut().clear();
                self.output.set_vec(vec![]);
                self.show_result(&ui);
            }
            Err(e) => {
                ui.set_headline("The check did not work".into());
                ui.set_note(format!("{e:#}").into());
                ui.set_page(Page::Failed);
            }
        }
    }

    fn show_plan(&self, plan: Vec<Planned>) {
        let ui = self.ui();
        let lines: Vec<PlanLine> = plan.iter().flat_map(|p| view::plan(&p.project, &p.steps, p.trouble.as_deref())).collect();
        ui.set_plan(Rc::new(VecModel::from(lines)).into());
        ui.set_can_run(plan.iter().flat_map(|p| &p.steps).any(|s| s.command.is_ok()));
        *self.plan.borrow_mut() = plan;
    }

    fn show_end(&self, ui: &MainWindow) {
        for i in 0..self.fates.borrow().len() {
            if self.fates.borrow()[i].1.is_none() {
                self.set_note(i, |_| Note::new(Mark::None, "Not started"));
            }
        }
        // From now on the places in the list may change.
        let fates = self.fates.take();
        drop_leftovers(&mut self.found.borrow_mut().projects);
        let good = fates.iter().filter(|f| f.1.as_ref().is_some_and(Fate::good)).count();
        let cancelled = fates.iter().any(|f| matches!(f.1, None | Some(Fate::Cancelled)));
        let of = view::projects(fates.len());
        let headline = match (cancelled, good) {
            (true, 0) => "Cancelled. No project was finished".to_string(),
            (true, _) => format!("Cancelled. {good} of {of} finished"),
            (_, n) if n == fates.len() => "Everything was downloaded".into(),
            (_, 0) => "The download did not work".into(),
            _ => format!("{good} of {of} downloaded"),
        };
        ui.set_progress(headline.into());
        ui.set_progress_note(if cancelled { "What was already downloaded stays." } else { "Each project was checked again." }.into());
        ui.set_running(false);
        self.show_board();
        ui.invoke_focus_board();
    }

    fn show_result(&self, ui: &MainWindow) {
        let found = self.found.borrow();
        if found.projects.is_empty() {
            ui.set_headline(if found.cancelled { "Cancelled before anything was checked" } else { "No projects found" }.into());
            let looks = "beforecut looks for the lockfiles of Cargo, npm, pnpm, yarn and bun, and for Gradle wrappers.";
            let note = if found.unreadable > 0 { format!("{looks} {}", view::notice(&found)) } else { looks.into() };
            ui.set_note(if found.cancelled { "".into() } else { note.into() });
            return ui.set_page(Page::Empty);
        }
        ui.set_notice(view::notice(&found).into());
        drop(found);
        ui.set_page(Page::Board);
        self.show_board();
        // The first column that has something to say.
        ui.set_seen(self.columns.iter().position(|c| c.row_count() > 0).unwrap_or(0) as i32);
        ui.invoke_focus_board();
    }

    /// Puts every project on its place, and shows the chosen one.
    fn show_board(&self) {
        let (ui, found, root) = (self.ui(), self.found.borrow(), self.root.borrow());
        let (notes, chosen) = (self.notes.borrow(), self.chosen.borrow());
        let mut shown: [Vec<usize>; 3] = Default::default();
        for (i, p) in found.projects.iter().enumerate() {
            shown[view::column(&p.status)].push(i);
        }
        let (mut at, mut project) = ((-1, -1), None);
        for (c, (model, places)) in self.columns.iter().zip(&shown).enumerate() {
            renew(model, places.iter().map(|&i| view::card(&found.projects[i], &root, notes.get(&key(&found.projects[i])))).collect());
            if let Some(row) = places.iter().position(|&i| Some(key(&found.projects[i])) == *chosen) {
                (at, project) = ((c as i32, row as i32), Some(&found.projects[places[row]]));
            }
        }
        ui.set_missing(shown[0].len() as i32);
        *self.shown.borrow_mut() = shown;
        ui.set_chosen_column(at.0);
        ui.set_chosen_row(at.1);
        ui.set_chosen_missing(at.0 == 0);
        let Some(p) = project else { return };
        let reason = match &p.status {
            Status::Ready => "Everything it needs is on this machine.".into(),
            Status::Missing(_) => format!("Missing: {}", p.reason(200)),
            Status::Unsure(_) => p.reason(200),
        };
        let reason = match notes.get(&key(p)) {
            Some(n) if n.mark == Mark::Bad => format!("{}\n{reason}", n.text),
            _ => reason,
        };
        ui.set_chosen_name(view::name(&p.dir).into());
        ui.set_chosen_path(upright(&p.dir.to_string_lossy()).into());
        ui.set_chosen_reason(reason.into());
    }

    fn choose(&self, column: usize, row: usize) {
        let ui = self.ui();
        let Some(&i) = self.shown.borrow().get(column).and_then(|c| c.get(row)) else { return };
        if ui.get_running() {
            return;
        }
        self.drop_plan();
        *self.chosen.borrow_mut() = Some(key(&self.found.borrow().projects[i]));
        ui.set_seen(column as i32);
        ui.set_panel(Panel::Details);
        self.show_board();
    }

    /// The arrow keys. Left and right go to the next column that has a card.
    fn go(&self, columns: i32, rows: i32) {
        let ui = self.ui();
        let lens: Vec<i32> = self.columns.iter().map(|c| c.row_count() as i32).collect();
        let (mut column, row) = (ui.get_chosen_column(), ui.get_chosen_row());
        if column < 0 {
            // Nothing is chosen yet: start at the top.
            let start = usize::try_from(ui.get_seen()).ok().filter(|&c| lens[c] > 0).or(lens.iter().position(|l| *l > 0));
            return if let Some(c) = start { self.choose(c, 0) };
        }
        let mut next = column + columns;
        while columns != 0 && (0..3).contains(&next) {
            if lens[next as usize] > 0 {
                column = next;
                break;
            }
            next += columns;
        }
        self.choose(column as usize, row.saturating_add(rows).clamp(0, lens[column as usize] - 1) as usize);
    }

    fn show_in_folder(self: &Rc<Self>) {
        let Some((dir, _)) = self.chosen.borrow().clone() else { return };
        if let Err(e) = crate::reveal::reveal(&dir) {
            self.ui().set_notice(format!("The folder could not be shown: {e}").into());
        }
    }
}

/// Changes only the cards that differ, so a column stays where it was scrolled to.
fn renew(model: &VecModel<Card>, cards: Vec<Card>) {
    let same = |i: usize, card: &Card| model.row_data(i).as_ref() == Some(card);
    let start = cards.iter().enumerate().take_while(|(i, c)| same(*i, c)).count();
    let (old, new) = (model.row_count(), cards.len());
    let end = (0..old.min(new) - start).take_while(|n| same(old - 1 - n, &cards[new - 1 - n])).count();
    let both = old.min(new) - end;
    let mut cards = cards.into_iter().enumerate().skip(start).take(new - end - start);
    for (i, card) in cards.by_ref().take(both - start) {
        model.set_row_data(i, card);
    }
    (both..old - end).for_each(|_| drop(model.remove(both)));
    cards.for_each(|(i, card)| model.insert(i, card));
}

fn show_progress(ui: &MainWindow, p: Progress) {
    match p {
        Progress::Looking { folders } => ui.set_note(if folders == 1 { "1 folder".into() } else { format!("{folders} folders") }.into()),
        Progress::Checking { done, of } => {
            ui.set_headline("Checking the projects…".into());
            ui.set_note(format!("{done} of {of}").into());
            ui.set_done(if of == 0 { -1.0 } else { done as f32 / of as f32 });
        }
    }
}

fn download(plan: Vec<Planned>, caches: &Caches, cancel: &Cancel, send: &Sender<News>) {
    let tell = |n: News| drop(send.send(n));
    let mut ready: Vec<PathBuf> = Vec::new();
    for (i, Planned { project, steps, mut trouble, .. }) in plan.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return;
        }
        if project.kind.is_js() && ready.contains(&project.dir) {
            tell(News::Ended(i, Fate::NotNeeded));
            continue;
        }
        tell(News::Started(i));
        tell(News::Line(project.dir.to_string_lossy().into_owned()));
        for step in steps {
            tell(News::Line(format!("> {}", step.short())));
            let ended = step.command.and_then(|mut c| Ok(run::live(&mut c, Some(cancel), &|_, l| tell(News::Line(l.to_string())))?));
            match ended {
                Ok(None) => break,
                Ok(Some(status)) if status.success() => {}
                Ok(Some(status)) => {
                    let code = status.code().map_or("was stopped".into(), |c| format!("ended with error {c}"));
                    trouble = Some(format!("{} {code}", step.program));
                }
                Err(e) => trouble = Some(format!("{e:#}")),
            }
        }
        // Also after a cancel: what is there now may differ from before.
        tell(News::Checking(i));
        let status = check_until(&project.dir, project.kind, caches, None);
        if status == Status::Ready {
            ready.push(project.dir.clone());
        }
        let cut_short = cancel.is_cancelled() && status != Status::Ready;
        let fate = if cut_short { Fate::Cancelled } else { Fate::Checked(status, trouble) };
        tell(News::Line(format!("= {}", fate.note(&project).text)));
        tell(News::Line(String::new()));
        tell(News::Ended(i, fate));
    }
}
