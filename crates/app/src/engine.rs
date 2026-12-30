//! Work done outside the interface thread.
//!
//! The window sends a [`Command`] and later receives an [`Event`]. A command
//! can be repeated, so a question such as an unknown server or a locked vault
//! interrupts it without losing what the user wanted to do.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use eframe::egui;
use plikret_core::location::DataDir;
use plikret_core::model::{Deployment, Entry, Location, Profile, TransferState};
use plikret_core::plan::{ActionKind, Mode, Options, Plan};
use plikret_core::rules::RuleSet;
use plikret_core::store::Store;
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, t};
use plikret_net::backend::{Operator, Question};
use plikret_net::deploy::{self, Pair, Run};
use plikret_net::hub::{Access, Hub};
use plikret_net::queue::{DEFAULT_PARALLEL, Queue};
use plikret_net::{Backend, ops};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Origin recorded in plans prepared by the window.
pub const ORIGIN: &str = "app";
/// Owner of the queue that belongs to the window.
const OWNER: &str = "window";
/// Nested network operations need more than the default stack.
const STACK: usize = 8 * 1024 * 1024;

pub const PARALLEL: &str = "parallel";
pub const VERIFY: &str = "verify";
pub const LIMIT: &str = "limit-kib";

/// Panel that asked for a listing.
pub type Side = usize;

#[derive(Clone)]
pub enum Command {
    List {
        side: Side,
        /// Increases with every request, so late answers can be ignored.
        number: u64,
        /// An empty path means the initial directory.
        place: Location,
    },
    Copy {
        source: Location,
        target: Location,
        names: Vec<String>,
        /// Shows the plan even when it only adds files.
        ask: bool,
    },
    Delete {
        root: Location,
        names: Vec<String>,
    },
    Deploy {
        project: Uuid,
        target: String,
        mode: Mode,
        max_deletes: usize,
    },
    /// Compares two opened directories with everything below them.
    Sync {
        source: Location,
        target: Location,
        mode: Mode,
        max_deletes: usize,
    },
    Restore {
        job: Uuid,
        withdraw: bool,
    },
    Execute {
        plan: Uuid,
        label: String,
        after: After,
    },
    /// Removes directories without files.
    Clear {
        root: Location,
        names: Vec<String>,
    },
    MakeDir {
        parent: Location,
        name: String,
    },
    Rename {
        parent: Location,
        from: String,
        to: String,
    },
    SetMode {
        parent: Location,
        names: Vec<String>,
        mode: u32,
    },
    Test(Uuid),
}

/// Work that follows a successful plan.
#[derive(Clone, Default)]
pub enum After {
    #[default]
    Nothing,
    /// Removes the directories that remained after deleting files.
    Clear { root: Location, names: Vec<String> },
}

pub enum Event {
    Listed {
        side: Side,
        number: u64,
        path: String,
        entries: Vec<Entry>,
    },
    Planned {
        plan: Plan,
        after: After,
        ask: bool,
    },
    Executed(Deployment),
    /// A single operation succeeded in this directory.
    Changed(Location),
    Connected(String),
    Failed {
        command: Command,
        error: Error,
    },
    Asked {
        title: String,
        questions: Vec<Question>,
        answer: oneshot::Sender<Option<Vec<Zeroizing<String>>>>,
    },
}

/// Work visible in the status bar.
pub struct Operation {
    id: Uuid,
    pub label: String,
    pub entries: AtomicUsize,
    pub cancel: CancellationToken,
}

pub struct Engine {
    pub data: DataDir,
    pub store: Arc<Store>,
    pub hub: Arc<Hub>,
    pub queue: Arc<Queue>,
    runtime: Runtime,
    ctx: egui::Context,
    events: Sender<Event>,
    operations: Arc<Mutex<Vec<Arc<Operation>>>>,
}

/// Forwards questions of servers to the window.
struct Window {
    events: Sender<Event>,
    ctx: egui::Context,
}

#[async_trait]
impl Operator for Window {
    async fn ask(&self, _: &Profile, title: &str, questions: Vec<Question>) -> Option<Vec<Zeroizing<String>>> {
        let (answer, wait) = oneshot::channel();
        self.events.send(Event::Asked { title: title.into(), questions, answer }).ok()?;
        self.ctx.request_repaint();
        wait.await.ok().flatten()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    pub fn start(data: DataDir, store: Arc<Store>, ctx: egui::Context) -> Result<(Self, Receiver<Event>)> {
        let runtime = tokio::runtime::Builder::new_multi_thread().thread_stack_size(STACK).enable_all().build()?;
        let (events, inbox) = channel();
        let vault = Arc::new(Mutex::new(Vault::open(&data.vault())?));
        let operator = Window { events: events.clone(), ctx: ctx.clone() };
        let hub = Arc::new(Hub::new(store.clone(), vault, Arc::new(operator)));
        hub.limit.set_kib(store.setting(LIMIT)?.unwrap_or(0));

        // Nothing starts on its own after the program is opened again.
        let mut left = store.recover_transfers(OWNER)?;
        left.retain(|t| t.state == TransferState::Queued);
        for t in &mut left {
            t.state = TransferState::Paused;
        }
        store.save_transfers(OWNER, &left)?;
        let queue = {
            let _inside = runtime.enter();
            let ctx = ctx.clone();
            Queue::start(hub.clone(), OWNER, move || ctx.request_repaint())?
        };
        queue.set_parallel(store.setting(PARALLEL)?.unwrap_or(DEFAULT_PARALLEL));
        let operations = Arc::default();
        Ok((Self { data, store, hub, queue, runtime, ctx, events, operations }, inbox))
    }

    pub fn vault(&self) -> MutexGuard<'_, Vault> {
        lock(&self.hub.vault)
    }

    pub fn operations(&self) -> Vec<Arc<Operation>> {
        lock(&self.operations).clone()
    }

    /// Runs work that changes the queue and may start background tasks.
    pub fn inside<T>(&self, work: impl FnOnce() -> T) -> T {
        let _inside = self.runtime.enter();
        work()
    }

    /// Stops everything in a way that allows continuing later.
    pub fn stop(&self) {
        for operation in self.operations() {
            operation.cancel.cancel();
        }
        let ids: Vec<_> = self.queue.snapshot().iter().map(|t| t.id).collect();
        let _ = self.inside(|| self.queue.pause(&ids));
    }

    pub fn context(&self) -> egui::Context {
        self.ctx.clone()
    }

    /// Runs work that is not shown among the operations.
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.runtime.spawn(work);
    }

    /// Whether a transfer or a deployment is in progress.
    pub fn is_working(&self) -> bool {
        self.queue.totals().running > 0 || !lock(&self.operations).is_empty()
    }

    pub fn send(&self, command: Command) {
        let operation = Arc::new(Operation {
            id: Uuid::new_v4(),
            label: command.label(),
            entries: AtomicUsize::new(0),
            cancel: CancellationToken::new(),
        });
        lock(&self.operations).push(operation.clone());
        let worker = Worker {
            store: self.store.clone(),
            hub: self.hub.clone(),
            queue: self.queue.clone(),
            backups: self.data.backups(),
            operation: operation.clone(),
            ctx: self.ctx.clone(),
        };
        let (events, ctx, operations) = (self.events.clone(), self.ctx.clone(), self.operations.clone());
        self.runtime.spawn(async move {
            // A separate task keeps the list of operations correct after a panic.
            let work = tokio::spawn(async move {
                let result = worker.run(command.clone()).await;
                result.unwrap_or_else(|error| Event::Failed { command, error })
            });
            if let Ok(event) = work.await {
                let _ = events.send(event);
            }
            lock(&operations).retain(|o| o.id != operation.id);
            ctx.request_repaint();
        });
    }
}

impl Command {
    fn label(&self) -> String {
        match self {
            Self::List { place, .. } => t!("app.op_list", path = place.path),
            Self::Copy { target, .. } => t!("app.op_compare", path = target.path),
            Self::Delete { root, .. } => t!("app.op_delete", path = root.path),
            Self::Deploy { target, .. } => t!("app.op_compare", path = target),
            Self::Sync { target, .. } => t!("app.op_compare", path = target.path),
            Self::Restore { .. } => t!("app.op_restore"),
            Self::Execute { label, .. } => label.clone(),
            Self::Clear { root, .. } => t!("app.op_delete", path = root.path),
            Self::MakeDir { name, .. } => name.clone(),
            Self::Rename { to, .. } => to.clone(),
            Self::SetMode { .. } => t!("app.permissions"),
            Self::Test(_) => t!("app.op_test"),
        }
    }
}

struct Worker {
    store: Arc<Store>,
    hub: Arc<Hub>,
    queue: Arc<Queue>,
    backups: PathBuf,
    operation: Arc<Operation>,
    ctx: egui::Context,
}

impl Worker {
    async fn run(&self, command: Command) -> Result<Event> {
        let (hub, cancel) = (&*self.hub, &self.operation.cancel);
        let progress = |count: usize| {
            self.operation.entries.store(count, Ordering::Relaxed);
            self.ctx.request_repaint();
        };
        match command {
            Command::List { side, number, place } => {
                let work = async {
                    let backend = hub.open(place.profile, Access::Read).await?;
                    let path = if place.path.is_empty() { backend.home().await? } else { place.path };
                    Ok::<_, Error>((backend.list(&path).await?, path))
                };
                let (entries, path) = tokio::select! {
                    result = work => result?,
                    () = cancel.cancelled() => return Err(Error::Cancelled),
                };
                Ok(Event::Listed { side, number, path, entries })
            }
            Command::Copy { source, target, names, ask } => {
                self.writable(&target)?;
                let plan = deploy::prepare_files(hub, source, target, names, cancel, &progress).await?;
                Ok(Event::Planned { plan, after: After::Nothing, ask })
            }
            Command::Delete { root, names } => {
                self.writable(&root)?;
                let plan = deploy::prepare_deletion(hub, &root, &names, cancel, &progress).await?;
                Ok(Event::Planned { plan, after: After::Clear { root, names }, ask: true })
            }
            Command::Deploy { project, target, mode, max_deletes } => {
                let project = self.store.find_project(&project.to_string())?;
                let profile = project
                    .targets
                    .get(&target)
                    .map(|t| self.store.profile(t.profile))
                    .transpose()?
                    .ok_or_else(|| Error::NotFound(target.clone().into()))?;
                let pair = Pair::of_project(&project, &target, &profile)?;
                let options = Options { max_deletes, ..Options::new(mode) };
                let plan = deploy::prepare(hub, &pair, options, cancel, &progress).await?.plan;
                Ok(Event::Planned { plan, after: After::Nothing, ask: true })
            }
            Command::Sync { source, target, mode, max_deletes } => {
                self.writable(&target)?;
                let pair = self.pair(source, target)?;
                let options = Options { max_deletes, ..Options::new(mode) };
                let plan = deploy::prepare(hub, &pair, options, cancel, &progress).await?.plan;
                Ok(Event::Planned { plan, after: After::Nothing, ask: true })
            }
            Command::Restore { job, withdraw } => {
                let plan = deploy::prepare_restore(hub, &self.backups, job, &[], withdraw).await?;
                Ok(Event::Planned { plan, after: After::Nothing, ask: true })
            }
            Command::Execute { plan, after, .. } => {
                let verify = self.store.setting(VERIFY)?.unwrap_or(false);
                let run = Run { hub, queue: &self.queue, backups: &self.backups, verify, cancel };
                let done = deploy::execute(&run, plan).await?;
                if let (0, After::Clear { root, names }) = (done.code, after) {
                    ops::clear(hub, &root, &names).await?;
                }
                Ok(Event::Executed(done))
            }
            Command::Clear { root, names } => {
                self.writable(&root)?;
                ops::clear(hub, &root, &names).await?;
                Ok(Event::Changed(root))
            }
            Command::MakeDir { parent, name } => {
                self.writable(&parent)?;
                ops::make_dir(hub, &parent, &name).await?;
                Ok(Event::Changed(parent))
            }
            Command::Rename { parent, from, to } => {
                self.writable(&parent)?;
                ops::rename(hub, &parent, &from, &to).await?;
                Ok(Event::Changed(parent))
            }
            Command::SetMode { parent, names, mode } => {
                self.writable(&parent)?;
                for name in names {
                    let path = plikret_core::path::join(&parent.path, &name)?;
                    ops::set_mode(hub, &Location { profile: parent.profile, path }, mode).await?;
                }
                Ok(Event::Changed(parent))
            }
            Command::Test(id) => {
                let profile = self.store.profile(id)?;
                hub.open_profile(&profile, Access::Read).await?;
                Ok(Event::Connected(profile.name))
            }
        }
    }

    /// The directories of a project bring its rules and its last common state.
    fn pair(&self, source: Location, target: Location) -> Result<Pair> {
        let place = target.profile.or(source.profile).map(|id| self.store.profile(id)).transpose()?;
        if let Some(profile) = &place {
            for project in self.store.projects()? {
                for name in project.targets.keys() {
                    let Ok(pair) = Pair::of_project(&project, name, profile) else { continue };
                    if pair.source == source && pair.target == target {
                        return Ok(pair);
                    }
                }
            }
        }
        let server = target.profile.and(place).map(|p| format!("{} ", deploy::describe(&p)));
        let label = format!("{}{}", server.unwrap_or_default(), target.path);
        Ok(Pair { label, project: None, source, target, rules: RuleSet::default(), only: None })
    }

    /// Reports a read-only profile before any work begins.
    fn writable(&self, place: &Location) -> Result<()> {
        place.profile.map_or(Ok(()), |id| self.store.profile(id)?.ensure_writable())
    }
}

/// Whether the plan contains anything to do or to decide.
pub fn is_empty(plan: &Plan) -> bool {
    plan.actions.iter().all(|a| a.kind == ActionKind::Skip)
}
