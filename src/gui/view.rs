//! Puts projects, plans and results into words for the window.

use std::path::Path;

use beforecut::fetch::Step;
use beforecut::project::{Found, Kind, Project, Status};

use crate::{Card, Mark, Part, PlanLine};

/// The column a project stands in: missing, unsure or ready.
pub fn column(status: &Status) -> usize {
    match status {
        Status::Missing(_) => 0,
        Status::Unsure(_) => 1,
        Status::Ready => 2,
    }
}

/// The last part of a path, for the screen.
pub fn name(dir: &Path) -> String {
    upright(&dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy())
}

/// What is known about a download: shown on the card until the next check.
#[derive(Clone, Default)]
pub struct Note {
    pub mark: Mark,
    pub text: String,
}

impl Note {
    pub fn new(mark: Mark, text: impl Into<String>) -> Self {
        Self { mark, text: text.into() }
    }
}

/// The reason in a few words. The panel under the board has all of it.
fn short(p: &Project) -> String {
    let why = p.reason(3);
    match p.kind {
        Kind::Gradle if why.contains(" is here. ") => "its libraries need a test build".into(),
        Kind::Yarn if why.contains("cannot check yarn.lock") => "installed, but not checked".into(),
        _ => why,
    }
}

pub fn card(p: &Project, root: &Path, note: Option<&Note>) -> Card {
    // From the searched folder on, because two projects can have the same last name.
    let place = p.dir.strip_prefix(root).ok().filter(|d| !d.as_os_str().is_empty());
    let kind = match p.kind {
        Kind::Cargo => "Cargo",
        Kind::Gradle => "Gradle",
        other => other.name(),
    };
    Card {
        name: place.map_or_else(|| name(&p.dir), |d| upright(&d.to_string_lossy())).into(),
        kind: kind.into(),
        reason: note.map_or_else(|| short(p), |n| n.text.clone()).into(),
        mark: note.map_or(Mark::None, |n| n.mark),
    }
}

/// `n` projects, in words.
pub fn projects(n: usize) -> String {
    if n == 1 { "1 project".into() } else { format!("{n} projects") }
}

/// What a check could not do, if anything.
pub fn notice(found: &Found) -> String {
    let mut out = Vec::new();
    if found.cancelled {
        let left = if found.unchecked > 0 { format!(", {} not checked", projects(found.unchecked)) } else { String::new() };
        out.push(format!("Cancelled after {}{left}.", projects(found.projects.len())));
    }
    match found.unreadable {
        0 => {}
        1 => out.push("1 folder could not be opened, so a project in it would be missed.".into()),
        n => out.push(format!("{n} folders could not be opened, so projects in them would be missed.")),
    }
    out.join(" ")
}

/// Every command in full, with the folder it runs in. Each package has its own line.
pub fn plan(project: &Project, steps: &[Step], trouble: Option<&str>) -> Vec<PlanLine> {
    let line = |part, text: &str| PlanLine { part, text: upright(text).into() };
    let mut out = vec![line(Part::Folder, &project.dir.to_string_lossy())];
    for s in steps {
        let split = s.args.iter().position(|a| a == "--").map_or(s.args.len(), |n| n + 1);
        out.push(line(Part::Command, &format!("{} {}", s.program, s.args[..split].join(" "))));
        out.extend(s.args[split..].iter().map(|a| line(Part::Item, a)));
        if let Err(why) = &s.command {
            out.push(line(Part::Trouble, &format!("Cannot run: {why:#}")));
        }
    }
    if let Some(why) = trouble {
        out.push(line(Part::Trouble, why));
    } else if steps.is_empty() {
        out.push(line(Part::Trouble, "Nothing has to be downloaded here any more."));
    }
    out
}

/// How the download of one project ended.
#[derive(Debug)]
pub enum Fate {
    Cancelled,
    /// Another package manager in the same folder has everything already.
    NotNeeded,
    /// What a new check says, and what went wrong on the way.
    Checked(Status, Option<String>),
}

impl Fate {
    pub fn good(&self) -> bool {
        matches!(self, Self::NotNeeded | Self::Checked(Status::Ready, _) | Self::Checked(Status::Unsure(_), None))
    }

    /// What the card says about it.
    pub fn note(&self, project: &Project) -> Note {
        let after = |status: &Status| Project { status: status.clone(), ..project.clone() }.reason(3);
        match self {
            Self::Cancelled => Note::new(Mark::None, "Cancelled"),
            Self::NotNeeded => Note::new(Mark::None, "Not needed: the packages are here through another package manager"),
            Self::Checked(Status::Ready, _) => Note::new(Mark::Good, "Ready now"),
            Self::Checked(_, Some(why)) => Note::new(Mark::Bad, format!("Failed: {why}")),
            Self::Checked(s @ Status::Missing(_), None) => Note::new(Mark::Bad, format!("Still missing: {}", after(s))),
            Self::Checked(s @ Status::Unsure(_), None) => Note::new(Mark::Good, format!("Downloaded. {}", after(s))),
        }
    }
}

/// Right-to-left names make a path jump around, so each part of a path is kept in its place.
pub fn upright(text: &str) -> String {
    const MARK: char = '\u{200e}';
    let rtl = |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}');
    if !text.chars().any(rtl) {
        return text.to_string();
    }
    let mut out = String::from(MARK);
    for c in text.chars() {
        out.push(c);
        if c == '/' || c == '\\' {
            out.push(MARK);
        }
    }
    out
}
