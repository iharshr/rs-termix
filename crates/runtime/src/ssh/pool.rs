//! Shared connections. One dial at a time per destination, reuse while the
//! credentials are the same, and a close once nobody has used one for a while.
use super::{
    Engine, Inner, Interaction, SshError, Target,
    connect::{self, Connection, lock},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};

/// Connections to one destination.
pub(super) const CONNECTIONS: usize = 4;
/// Below the OpenSSH default of ten, which other clients share.
pub(super) const SESSIONS: usize = 8;

#[derive(Default)]
struct Entry {
    /// Held while dialing, including any question for the user.
    gate: tokio::sync::Mutex<()>,
    connections: Mutex<Vec<Arc<Connection>>>,
    failure: Mutex<Option<Failure>>,
}
struct Failure {
    ended: Instant,
    silent: bool,
    error: SshError,
}
impl Entry {
    /// The error of an attempt that this caller was already waiting for.
    fn shared(&self, began: Instant, ask: Interaction) -> Option<SshError> {
        let failure = lock(&self.failure);
        let failure = failure.as_ref()?;
        // A silent failure says nothing about an attempt that may ask.
        let comparable = !failure.silent || ask == Interaction::Silent;
        if began >= failure.ended || !comparable {
            return None;
        }
        Some(match &failure.error {
            // Somebody else may only have mistyped a code. Nothing that this
            // caller has was rejected for good: a new login can still work.
            SshError::AuthFailed | SshError::BadPassphrase
                if ask == Interaction::Silent && !failure.silent =>
            {
                SshError::AuthNeeded(vec![])
            }
            error => error.clone(),
        })
    }
}

/// An entry in use. The last user removes it if there is no connection.
struct Held<'a> {
    pool: &'a Pool,
    target: &'a Target,
    entry: Option<Arc<Entry>>,
}
impl std::ops::Deref for Held<'_> {
    type Target = Entry;
    fn deref(&self) -> &Entry {
        self.entry.as_ref().expect("taken only on drop")
    }
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut entries = lock(&self.pool.entries);
        // Entries are cloned and given back only under this lock.
        drop(self.entry.take());
        let unused = entries
            .get(self.target)
            .is_some_and(|e| Arc::strong_count(e) == 1 && lock(&e.connections).is_empty());
        if unused {
            entries.remove(self.target);
            // The sweeper ends with the last entry.
            self.pool.wake.notify_one();
        }
    }
}

#[derive(Default)]
pub(super) struct Pool {
    entries: Mutex<HashMap<Target, Arc<Entry>>>,
    /// Also connections that left the pool but are still in use.
    all: Mutex<Vec<Weak<Connection>>>,
    sweeping: Mutex<bool>,
    pub(super) wake: Arc<Notify>,
    closing: AtomicBool,
}
impl Pool {
    fn entry<'a>(&'a self, target: &'a Target) -> Held<'a> {
        let entry = lock(&self.entries)
            .entry(target.clone())
            .or_default()
            .clone();
        Held {
            pool: self,
            target,
            entry: Some(entry),
        }
    }
    /// Make a new connection known to `close`.
    fn track(&self, connection: &Arc<Connection>) {
        let mut all = lock(&self.all);
        all.retain(|c| c.strong_count() > 0);
        all.push(Arc::downgrade(connection));
    }
    fn matching(&self, matches: impl Fn(&Connection) -> bool) -> Vec<Arc<Connection>> {
        let mut all = lock(&self.all);
        all.retain(|c| c.strong_count() > 0);
        all.iter()
            .filter_map(Weak::upgrade)
            .filter(|c| matches(c))
            .collect()
    }
    /// Remove matching connections from the pool.
    fn take(&self, matches: impl Fn(&Connection) -> bool) -> Vec<Arc<Connection>> {
        let mut taken = vec![];
        for entry in lock(&self.entries).values() {
            let mut connections = lock(&entry.connections);
            let (gone, kept): (Vec<_>, _) = std::mem::take(&mut *connections)
                .into_iter()
                .partition(|c| matches(c));
            *connections = kept;
            taken.extend(gone);
        }
        taken
    }
    /// Stop offering matching connections. Current users keep them.
    pub(super) fn retire(&self, matches: impl Fn(&Connection) -> bool) {
        for connection in self.take(matches) {
            connection.retire();
        }
    }
    /// Close matching connections, also those in use.
    pub(super) async fn close(&self, grace: Duration, matches: impl Fn(&Connection) -> bool) {
        // Not `retire`: that cuts an idle connection before it can say goodbye.
        // Taken first, so that none can join the pool and be missed below, and
        // held, so that an idle one lasts until then.
        let taken = self.take(&matches);
        let connections = self.matching(matches);
        futures_util::future::join_all(connections.iter().map(|c| c.close(grace))).await;
        drop(taken);
    }
    pub(super) async fn shutdown(&self, grace: Duration) {
        self.closing.store(true, Ordering::Release);
        self.close(grace, |_| true).await;
        self.wake.notify_one();
    }

    /// The next moment something has to be closed, after closing what is due.
    fn sweep(&self, idle: Duration) -> Sweep {
        let mut next: Option<Instant> = None;
        let mut due = vec![];
        let mut sweeping = lock(&self.sweeping);
        lock(&self.entries).retain(|_, entry| {
            let mut connections = lock(&entry.connections);
            connections.retain(|connection| {
                if !connection.alive() {
                    return false;
                }
                if connection.leases.load(Ordering::Acquire) > 0 {
                    return true;
                }
                let end = connection.idle_since() + idle;
                if end > Instant::now() {
                    next = Some(next.map_or(end, |n| n.min(end)));
                    return true;
                }
                due.push(connection.clone());
                false
            });
            // An entry someone holds is being dialed or about to be.
            !connections.is_empty() || Arc::strong_count(entry) > 1
        });
        if lock(&self.entries).is_empty() {
            *sweeping = false;
        }
        Sweep {
            finished: !*sweeping,
            next,
            due,
        }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        // The sweeper finds the engine gone and ends.
        self.wake.notify_one();
    }
}
struct Sweep {
    finished: bool,
    next: Option<Instant>,
    due: Vec<Arc<Connection>>,
}

/// Runs only while there are connections, and sleeps until one is due.
async fn sweeper(engine: Weak<Inner>, wake: Arc<Notify>) {
    loop {
        let sweep = match engine.upgrade() {
            Some(engine) => engine.pool.sweep(engine.options.limits.idle),
            None => return,
        };
        for connection in sweep.due {
            connection.close(Duration::from_secs(1)).await;
        }
        if sweep.finished {
            return;
        }
        match sweep.next {
            Some(next) => {
                let _ = tokio::time::timeout_at(next, wake.notified()).await;
            }
            None => wake.notified().await,
        }
    }
}

impl Engine {
    fn lease(&self, connection: Arc<Connection>, ask: Interaction) -> Lease {
        connection.leases.fetch_add(1, Ordering::SeqCst);
        Lease {
            engine: self.clone(),
            connection,
            ask,
            passive: false,
        }
    }

    /// A passive lease on a connection that somebody else is using right now.
    /// It never dials, asks, or waits for a dial. None also if the credentials
    /// have changed since that connection signed in.
    pub(crate) async fn borrow(&self, target: &Target) -> Option<Lease> {
        let stamp = self.inner.credentials(target).await.ok()?.stamp();
        let pool = &self.inner.pool;
        if pool.closing.load(Ordering::Acquire) {
            return None;
        }
        // Under the lock throughout: an entry that is cloned has to be given
        // back like in `Held`.
        let entries = lock(&pool.entries);
        let connections = lock(&entries.get(target)?.connections);
        let used = connections
            .iter()
            .filter(|c| c.alive() && c.stamp == stamp && c.leases.load(Ordering::Acquire) > 0);
        // Not one without a free session if there is another.
        let connection = used.min_by_key(|c| c.sessions.load(Ordering::Acquire))?;
        Some(Lease {
            engine: self.clone(),
            connection: connection.clone(),
            ask: Interaction::Silent,
            passive: true,
        })
    }

    /// Lease a pooled connection that `fits`. This forgets dead connections and
    /// those with other credentials. Existing leases keep the latter open until
    /// they end. Leasing under the lock keeps the sweeper from closing the
    /// connection in between. Also whether there is no room for another one.
    fn reuse(
        &self,
        entry: &Entry,
        stamp: &str,
        ask: Interaction,
        fits: impl Fn(&Arc<Connection>) -> bool,
    ) -> (Option<Lease>, bool) {
        let mut connections = lock(&entry.connections);
        connections.retain(|c| {
            let current = c.alive() && c.stamp == stamp;
            if !current {
                c.retire();
            }
            current
        });
        let found = connections.iter().find(|c| fits(c));
        let lease = found.map(|c| self.lease(c.clone(), ask));
        (lease, connections.len() >= CONNECTIONS)
    }

    /// Dial, and refuse the result if its host key was forgotten meanwhile.
    async fn dial(&self, target: &Target, ask: Interaction) -> Result<Arc<Connection>, SshError> {
        let connection = Arc::new(connect::establish(&self.inner, target, ask).await?);
        // `forget_host_key` has either deleted the key before the check, or finds
        // the connection here and closes it.
        self.inner.pool.track(&connection);
        if let Err(error) = connect::still_trusted(&self.inner, &connection).await {
            connection.close(Duration::from_secs(1)).await;
            return Err(error);
        }
        Ok(connection)
    }

    /// Also whether the connection existed before.
    pub(super) async fn acquire(
        &self,
        target: &Target,
        ask: Interaction,
    ) -> Result<(Lease, bool), SshError> {
        self.acquire_with(target, ask, |_| true).await
    }

    /// A pooled connection that `fits`, or a new one.
    pub(super) async fn acquire_with(
        &self,
        target: &Target,
        ask: Interaction,
        fits: impl Fn(&Arc<Connection>) -> bool,
    ) -> Result<(Lease, bool), SshError> {
        let pool = &self.inner.pool;
        let began = Instant::now();
        let open = || match pool.closing.load(Ordering::Acquire) {
            true => Err(SshError::Cancelled),
            false => Ok(()),
        };
        open()?;
        let stamp = self.inner.credentials(target).await?.stamp();
        let entry = pool.entry(target);
        if let (Some(lease), _) = self.reuse(&entry, &stamp, ask, &fits) {
            return Ok((lease, true));
        }
        let _gate = entry.gate.lock().await;
        open()?;
        // Everything may have changed while waiting.
        let stamp = self.inner.credentials(target).await?.stamp();
        let (lease, full) = self.reuse(&entry, &stamp, ask, &fits);
        if let Some(lease) = lease {
            return Ok((lease, true));
        }
        if full {
            return Err(SshError::ChannelRefused);
        }
        if let Some(error) = entry.shared(began, ask) {
            return Err(error);
        }
        let connection = match self.dial(target, ask).await {
            Ok(connection) => connection,
            Err(error) => {
                log::warn!(
                    "ssh connect failed: {} (host {})",
                    error.code(),
                    target.host_id.as_deref().unwrap_or("quick")
                );
                *lock(&entry.failure) = Some(Failure {
                    ended: Instant::now(),
                    silent: ask == Interaction::Silent,
                    error: error.clone(),
                });
                return Err(error);
            }
        };
        *lock(&entry.failure) = None;
        let lease = self.lease(connection.clone(), ask);
        lock(&entry.connections).push(connection);
        // Shutdown has either seen the connection above or is seen here.
        if let Err(error) = open() {
            lease.connection.close(Duration::from_secs(1)).await;
            return Err(error);
        }
        self.sweep_later();
        Ok((lease, false))
    }

    fn sweep_later(&self) {
        let pool = &self.inner.pool;
        let mut sweeping = lock(&pool.sweeping);
        if !*sweeping {
            *sweeping = true;
            tokio::spawn(sweeper(Arc::downgrade(&self.inner), pool.wake.clone()));
        }
    }
}

/// The use of one connection. It stays open while there are leases, not counting
/// passive ones: those use what is open and end with it.
pub(crate) struct Lease {
    pub(super) engine: Engine,
    pub(super) connection: Arc<Connection>,
    pub(super) ask: Interaction,
    /// From `borrow`. Neither counted nor a use of the connection.
    pub(super) passive: bool,
}
impl Clone for Lease {
    fn clone(&self) -> Self {
        if self.passive {
            return Self {
                engine: self.engine.clone(),
                connection: self.connection.clone(),
                ask: self.ask,
                passive: true,
            };
        }
        self.engine.lease(self.connection.clone(), self.ask)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !self.passive && self.connection.released() {
            self.engine.inner.pool.wake.notify_one();
        }
    }
}
impl Lease {
    /// The [`Engine::stamp`] that this connection signed in with.
    pub(crate) fn stamp(&self) -> &str {
        &self.connection.stamp
    }
    /// Some once the connection is gone.
    pub(crate) fn closed(&self) -> watch::Receiver<Option<SshError>> {
        self.connection.closed.clone()
    }
    /// What to tell the user about a connection that otherwise succeeded. Once.
    pub(crate) fn notice(&self) -> Option<&'static str> {
        self.connection.take_notice()
    }
    /// A lease on another connection to the same destination with a free
    /// session. `tried` are full.
    pub(super) async fn another(&self, tried: &[Arc<Connection>]) -> Result<Lease, SshError> {
        let fits = |c: &Arc<Connection>| {
            !tried.iter().any(|t| Arc::ptr_eq(t, c))
                && c.sessions.load(Ordering::Acquire) < SESSIONS
        };
        let target = &self.connection.target;
        let (lease, _) = self.engine.acquire_with(target, self.ask, fits).await?;
        Ok(lease)
    }
}

#[cfg(test)]
impl Pool {
    pub(super) fn open(&self) -> usize {
        self.matching(|c| c.alive()).len()
    }
    /// What the sweeper would close if no idle time were allowed.
    pub(super) fn sweep_now(&self) -> usize {
        self.sweep(Duration::ZERO).due.len()
    }
    /// Allocations kept for connections, including closed ones.
    pub(super) fn tracked(&self) -> usize {
        lock(&self.all).len()
    }
    pub(super) fn idle(&self) -> bool {
        lock(&self.entries).is_empty() && !*lock(&self.sweeping)
    }
}
