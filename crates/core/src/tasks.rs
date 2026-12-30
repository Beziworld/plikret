//! Tasks carried out at a chosen time.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::flow::format_time;
use crate::i18n::Message;
use crate::model::Location;
use crate::store::Store;
use crate::{Error, Result, path as paths};

const TASK: &str = "task/";
const STATE: &str = "task-state/";
/// Delay after which a task is reported as missed.
pub const LATE: Duration = Duration::minutes(15);

/// Time of a day on chosen days of a week.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    /// Monday is the lowest bit.
    pub days: u8,
    /// Minutes since midnight in the time zone of this computer.
    pub at: u16,
}

impl When {
    pub const EVERY_DAY: u8 = 0b111_1111;

    /// Reads days such as `1-5,7`, where Monday is 1; an empty text means every day.
    pub fn parse_days(text: &str) -> Result<u8> {
        let wrong = || Error::invalid(msg!("tasks.bad_days", text));
        let day = |text: &str| text.trim().parse::<u8>().ok().filter(|d| (1..=7).contains(d)).ok_or_else(wrong);
        if text.trim().is_empty() {
            return Ok(Self::EVERY_DAY);
        }
        let mut days = 0;
        for part in text.split(',') {
            let (from, to) = part.split_once('-').unwrap_or((part, part));
            let (from, to) = (day(from)?, day(to)?);
            if from > to {
                return Err(wrong());
            }
            (from..=to).for_each(|d| days |= 1 << (d - 1));
        }
        Ok(days)
    }

    pub fn day_name(day: u32) -> String {
        match day {
            0 => t!("tasks.monday"),
            1 => t!("tasks.tuesday"),
            2 => t!("tasks.wednesday"),
            3 => t!("tasks.thursday"),
            4 => t!("tasks.friday"),
            5 => t!("tasks.saturday"),
            _ => t!("tasks.sunday"),
        }
    }

    pub fn label(&self) -> String {
        let days = if self.days & Self::EVERY_DAY == Self::EVERY_DAY {
            t!("tasks.every_day")
        } else {
            (0..7).filter(|d| self.has(*d)).map(Self::day_name).collect::<Vec<_>>().join(", ")
        };
        format!("{days}, {}", format_time(self.at))
    }

    pub fn has(&self, day: u32) -> bool {
        self.days >> day & 1 == 1
    }

    /// Nearest chosen moment, going back or forward.
    fn nearest(&self, now: NaiveDateTime, forward: bool) -> Option<NaiveDateTime> {
        let time = NaiveTime::from_num_seconds_from_midnight_opt(u32::from(self.at) * 60, 0)?;
        (0..8).find_map(|i| {
            let date = now.date() + Duration::days(if forward { i } else { -i });
            let moment = date.and_time(time);
            let fits = if forward { moment > now } else { moment <= now };
            (fits && self.has(date.weekday().num_days_from_monday())).then_some(moment)
        })
    }

    pub fn last(&self, now: DateTime<Local>) -> Option<DateTime<Utc>> {
        self.nearest(now.naive_local(), false).map(instant)
    }

    pub fn next(&self, now: DateTime<Local>) -> Option<DateTime<Utc>> {
        self.nearest(now.naive_local(), true).map(instant)
    }
}

/// Moment of a local time. An hour left out in spring moves forward.
fn instant(time: NaiveDateTime) -> DateTime<Utc> {
    let found = Local.from_local_datetime(&time).earliest();
    let found = found.or_else(|| Local.from_local_datetime(&(time + Duration::hours(1))).earliest());
    found.map_or_else(|| time.and_utc(), |t| t.to_utc())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Mysql,
    Postgres,
}

/// Database reachable from the server with the copied files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Database {
    /// Identifies the password in the vault.
    pub id: Uuid,
    pub engine: Engine,
    pub name: String,
    /// Empty for the default of the server.
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
}

impl Database {
    pub fn secret_id(&self) -> String {
        format!("database:{}", self.id)
    }

    pub fn validate(&self) -> Result<()> {
        paths::check_windows_name(&self.name)?;
        for text in [&self.name, &self.user, &self.host] {
            // A text like an option would change the meaning of the command.
            if text.starts_with('-') || text.chars().any(char::is_control) {
                return Err(Error::invalid(msg!("tasks.bad_database", name = text)));
            }
        }
        Ok(())
    }

    /// Reads `mysql://user@host:port/name` or `postgres://…`, without a password.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = || Error::invalid(msg!("tasks.bad_database", name = text));
        let (engine, rest) = text.split_once("://").ok_or_else(bad)?;
        let engine = match engine {
            "mysql" | "mariadb" => Engine::Mysql,
            "postgres" | "postgresql" => Engine::Postgres,
            _ => return Err(bad()),
        };
        let (server, name) = rest.rsplit_once('/').ok_or_else(bad)?;
        let (user, server) = server.rsplit_once('@').unwrap_or(("", server));
        if user.contains(':') {
            return Err(Error::invalid(msg!("tasks.no_password_here")));
        }
        let (host, port) = match server.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse().map_err(|_| bad())?)),
            None => (server, None),
        };
        let made = Self { id: Uuid::new_v4(), engine, name: name.into(), user: user.into(), host: host.into(), port };
        made.validate()?;
        Ok(made)
    }

    /// Description in the form accepted by [`Database::parse`].
    pub fn address(&self) -> String {
        let engine = if self.engine == Engine::Mysql { "mysql" } else { "postgres" };
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{engine}://{user}{}{port}/{}", self.host, self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum What {
    /// Encrypted copy with older versions in a directory of this computer.
    Archive {
        source: Location,
        directory: String,
        #[serde(default)]
        databases: Vec<Database>,
        keep: usize,
        /// Largest size of all versions together.
        #[serde(default)]
        limit: Option<u64>,
        #[serde(default)]
        exclude: Vec<String>,
    },
    /// Plain copy of a directory in another place.
    Copy {
        source: Location,
        target: Location,
        /// Agreement to replacing files changed in the source. It does not
        /// cover production servers and deletions, which wait for a person.
        replace: bool,
        /// Also deletes files that are gone from the source.
        mirror: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub when: When,
    pub what: What,
    pub created: DateTime<Utc>,
}

/// Result of the last run, kept apart from the settings of the task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub started: Option<DateTime<Utc>>,
    /// Empty while running and after an interruption of the program.
    pub finished: Option<DateTime<Utc>>,
    pub failed: bool,
    #[serde(default)]
    pub text: Option<Message>,
    /// Failed attempts of the current run.
    #[serde(default)]
    pub attempts: u8,
    /// Moment of the next attempt.
    #[serde(default)]
    pub retry: Option<DateTime<Utc>>,
    /// Moment whose delay was already reported.
    #[serde(default)]
    pub reported: Option<DateTime<Utc>>,
}

impl Task {
    pub fn new(name: &str, when: When, what: What) -> Self {
        Self { id: Uuid::new_v4(), name: name.trim().into(), enabled: true, when, what, created: Utc::now() }
    }

    /// Password of the encrypted copies in the vault.
    pub fn secret_id(&self) -> String {
        format!("copies:{}", self.id)
    }

    /// All secrets that belong to the task.
    pub fn secrets(&self) -> Vec<String> {
        let databases = match &self.what {
            What::Archive { databases, .. } => databases.as_slice(),
            What::Copy { .. } => &[],
        };
        databases.iter().map(Database::secret_id).chain([self.secret_id()]).collect()
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty() || self.name.chars().any(char::is_control) {
            return Err(Error::invalid(msg!("tasks.bad_name")));
        }
        if self.when.days & When::EVERY_DAY == 0 || self.when.at >= 24 * 60 {
            return Err(Error::invalid(msg!("tasks.bad_time")));
        }
        match &self.what {
            What::Archive { source, directory, databases, keep, .. } => {
                if directory.trim().is_empty() || *keep == 0 {
                    return Err(Error::invalid(msg!("tasks.bad_archive")));
                }
                if source.profile.is_none() && !databases.is_empty() {
                    return Err(Error::invalid(msg!("tasks.database_needs_server")));
                }
                databases.iter().try_for_each(Database::validate)
            }
            What::Copy { source, target, .. } if source.profile == target.profile => {
                let inside = |a: &str, b: &str| paths::relative(a, b).is_some();
                if inside(&source.path, &target.path) || inside(&target.path, &source.path) {
                    return Err(Error::invalid(msg!("tasks.same_place")));
                }
                Ok(())
            }
            What::Copy { .. } => Ok(()),
        }
    }

    /// Origin of plans left by this task for a person.
    pub fn origin(&self) -> String {
        origin(self.id)
    }

    /// Moment for which the task still has to run.
    pub fn due(&self, state: &State, now: DateTime<Local>) -> Option<DateTime<Utc>> {
        if let Some(retry) = state.retry.filter(|_| self.enabled) {
            return (retry <= now).then_some(retry);
        }
        let since = state.started.map_or(self.created, |s| s.max(self.created));
        self.when.last(now).filter(|moment| self.enabled && *moment > since)
    }
}

/// Beginning of the origin of plans prepared by tasks.
pub const ORIGIN: &str = "task";

fn origin(id: Uuid) -> String {
    format!("{ORIGIN}:{id}")
}

/// Whether a plan was left by a task. Its run has ended, so the plan is
/// executed by the program in which a person approves it.
pub fn is_left(origin: &str) -> bool {
    origin.strip_prefix(ORIGIN).is_some_and(|rest| rest.starts_with(':'))
}

impl Store {
    pub fn tasks(&self) -> Result<Vec<Task>> {
        let mut tasks: Vec<Task> = self.settings_with(TASK)?;
        tasks.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
        Ok(tasks)
    }

    /// Finds a task by its name or identifier.
    pub fn find_task(&self, name: &str) -> Result<Task> {
        let mut found = self.tasks()?;
        found.retain(|t| t.name == name || t.id.to_string() == name);
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(Error::NotFound(msg!("tasks.none", name))),
            _ => Err(Error::Conflict(msg!("tasks.many", name))),
        }
    }

    /// Checks a task before anything is saved together with it.
    pub fn check_task(&self, task: &Task) -> Result<()> {
        task.validate()?;
        if self.tasks()?.iter().any(|t| t.id != task.id && t.name == task.name) {
            return Err(Error::Conflict(msg!("tasks.name_taken", name = task.name)));
        }
        Ok(())
    }

    /// Saves a task. A plan left by its earlier form is withdrawn.
    pub fn save_task(&self, task: &Task) -> Result<()> {
        self.check_task(task)?;
        self.withdraw_plans(&task.origin())?;
        self.set_setting(&format!("{TASK}{}", task.id), task)
    }

    pub fn delete_task(&self, id: Uuid) -> Result<()> {
        self.withdraw_plans(&origin(id))?;
        self.delete_setting(&format!("{TASK}{id}"))?;
        self.delete_setting(&format!("{STATE}{id}"))
    }

    pub fn task_state(&self, id: Uuid) -> Result<State> {
        Ok(self.setting(&format!("{STATE}{id}"))?.unwrap_or_default())
    }

    pub fn set_task_state(&self, id: Uuid, state: &State) -> Result<()> {
        self.set_setting(&format!("{STATE}{id}"), state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::parse_time;

    fn at(text: &str) -> DateTime<Local> {
        Local.from_local_datetime(&text.parse::<NaiveDateTime>().unwrap()).unwrap()
    }

    fn task(days: u8, clock: &str) -> Task {
        let place = |path: &str| Location { profile: None, path: path.into() };
        let what = What::Copy { source: place("C:/a"), target: place("C:/b"), replace: false, mirror: false };
        let mut task = Task::new("kopia", When { days, at: parse_time(clock).unwrap() }, what);
        task.created = at("2026-01-01T00:00:00").to_utc();
        task
    }

    #[test]
    fn a_task_is_due_once_for_every_chosen_moment() {
        // 2026-01-05 is a Monday.
        let t = task(0b1, "03:30");
        let mut state = State::default();
        assert_eq!(t.due(&state, at("2026-01-05T03:29:00")), None);
        let moment = t.due(&state, at("2026-01-05T03:30:00")).unwrap();
        assert_eq!(moment, at("2026-01-05T03:30:00").to_utc());
        // The program started two days later still finds it.
        assert_eq!(t.due(&state, at("2026-01-07T12:00:00")), Some(moment));
        state.started = Some(at("2026-01-07T12:00:00").to_utc());
        assert_eq!(t.due(&state, at("2026-01-11T23:59:00")), None);
        assert!(t.due(&state, at("2026-01-12T03:30:00")).is_some());
        assert_eq!(t.when.next(at("2026-01-05T03:30:00")), Some(at("2026-01-12T03:30:00").to_utc()));
        let later = at("2026-01-07T12:05:00").to_utc();
        state.retry = Some(later);
        assert_eq!(t.due(&state, at("2026-01-07T12:04:00")), None);
        assert_eq!(t.due(&state, at("2026-01-07T12:05:00")), Some(later));
        assert_eq!(Task { enabled: false, ..t }.due(&State::default(), at("2026-01-06T00:00:00")), None);
    }

    #[test]
    fn a_new_task_does_not_make_up_for_the_past() {
        let mut t = task(When::EVERY_DAY, "03:00");
        t.created = at("2026-01-05T10:00:00").to_utc();
        assert_eq!(t.due(&State::default(), at("2026-01-05T11:00:00")), None);
        assert!(t.due(&State::default(), at("2026-01-06T03:00:00")).is_some());
    }

    #[test]
    fn wrong_descriptions_are_refused() {
        for bad in ["8", "0", "5-1", "pn", "1,"] {
            assert!(When::parse_days(bad).is_err(), "{bad}");
        }
        assert_eq!((When::parse_days("1-3,7").unwrap(), When::parse_days("").unwrap()), (0b100_0111, 0b111_1111));
        assert!(task(0, "03:00").validate().is_err());
        let mut inside = task(1, "03:00");
        let What::Copy { target, .. } = &mut inside.what else { unreachable!() };
        target.path = "C:/a/kopia".into();
        assert!(inside.validate().is_err());

        let d = Database::parse("mysql://sklep@127.0.0.1:3307/sklep_db").unwrap();
        assert_eq!((d.engine, d.user.as_str(), d.port), (Engine::Mysql, "sklep", Some(3307)));
        assert_eq!(d.address(), "mysql://sklep@127.0.0.1:3307/sklep_db");
        assert_eq!(Database::parse("postgres:///app").unwrap().address(), "postgres:///app");
        for bad in ["mysql://a:tajne@b/c", "mysql://a/-x", "oracle://a/b", "mysql://a/b/../c:", "sklep"] {
            assert!(Database::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tasks_are_found_by_name() {
        let store = Store::in_memory().unwrap();
        let t = task(1, "03:00");
        store.save_task(&t).unwrap();
        assert!(matches!(store.save_task(&task(1, "04:00")), Err(Error::Conflict(_))));
        assert_eq!(store.find_task("kopia").unwrap(), t);
        store.set_task_state(t.id, &State { failed: true, ..State::default() }).unwrap();
        assert!(store.task_state(t.id).unwrap().failed);
        store.delete_task(t.id).unwrap();
        assert!(store.tasks().unwrap().is_empty() && store.task_state(t.id).unwrap() == State::default());
    }
}
