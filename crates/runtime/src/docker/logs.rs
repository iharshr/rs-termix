//! Container log streams, `POST /api/docker/streams`
//! for them and for statistics, and how such a long command is run.
use super::{
    App, Bytes, IntoResponse, Json, Manager, OFF, Response, State, StatusCode, Target,
    engine::Invocation,
    error, failure, guard,
    logline::{self, LogLine, Source},
    refusal,
    values::{ContainerId, Since, moment},
};
use crate::{
    ssh::{Exec, ExecOptions, Exit, SshError, StderrMode},
    streams::{self, Access, End, Feed, Reader},
};
use anyhow::{Context, Result, ensure};
use axum::{Router, extract::DefaultBodyLimit, routing::post};
use futures_util::FutureExt;
use rs_termix_core::{Endpoint, Store};
use serde::Deserialize;
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{Instant, sleep_until, timeout},
};

/// `docker::routes` merges this.
pub(super) fn routes() -> Router<App> {
    Router::new().route(
        "/api/docker/streams",
        post(handle).layer(DefaultBodyLimit::max(16 * 1024)),
    )
}

/// Containers of one request, as for the logs of a Compose project.
const CONTAINERS: usize = 20;
/// SSH sessions that all log streams of one host may hold, one per container.
/// The pool has 32, so terminals and actions keep room.
const HOST_SESSIONS: usize = 20;
/// The server frees the sessions of a stopped stream a moment later.
const FREEING: Duration = Duration::from_secs(2);
const TAIL: u32 = 500;
const TAIL_LIMIT: u32 = 5000;
/// Lines kept for a page that is slow or comes back.
const FEED: usize = 2 * 1024 * 1024;
/// What one line costs beside its text.
const OVERHEAD: usize = 64;
/// Lines are put in order within this time.
const BATCH: Duration = Duration::from_millis(50);
const BATCH_LINES: usize = 4096;
/// A stream that nobody reads ends after this. Long enough for a reload, short
/// enough that a hidden page leaves no process behind.
pub(super) const GRACE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });
/// Of stderr, to name the failure. Never quoted.
const TAIL_BYTES: usize = 2048;
pub(super) const LOST: &str = "The SSH connection was lost.";
const FAILED: &str = "Cannot read container logs";

pub(crate) struct LogsRequest {
    pub containers: Vec<String>,
    pub tail: u32,
    pub since: Option<String>,
    pub follow: bool,
}

/// A target with its engine, for a stream or a shell of `host`.
pub(super) async fn open(
    manager: &Manager,
    store: &Store,
    host: Option<Endpoint>,
) -> Result<Target> {
    ensure!(
        manager.enabled,
        "Start the browser runtime with --enable-docker to use Docker."
    );
    if let Some(endpoint) = &host {
        let current = store
            .get_host(&endpoint.id)
            .await
            .context("Cannot read SSH profile")?;
        ensure!(
            current.as_ref().map(Endpoint::from).as_ref() == Some(endpoint),
            "SSH profile changed. Select the host again."
        );
    }
    let mut target = manager.target(store, host).await?;
    let _permit = manager.reader().await?;
    manager.select(store, &mut target, false).await?;
    Ok(target)
}

/// What tells the streams of one engine, seen by one manager, apart. A producer
/// keeps the registry alive, so that its address is not used again meanwhile.
pub(super) fn engine_key(manager: &Manager, target: &Target) -> Result<String> {
    let engine = &target.selected()?.info.endpoint;
    let registry = Arc::as_ptr(&manager.registry) as usize;
    Ok(serde_json::to_string(&(registry, &target.host, engine))?)
}

type Pipe = Box<dyn AsyncRead + Send + Unpin>;

/// A command that runs until it ends or this is dropped. On a server it runs
/// under the job guard, which ends it when its input closes.
pub(super) struct Streaming {
    pub(super) stdout: Option<Pipe>,
    pub(super) stderr: Option<Pipe>,
    process: Process,
}

enum Process {
    Child(tokio::process::Child),
    Exec(Exec),
}

impl Streaming {
    pub(super) async fn start(target: &Target, args: &[&str], action: &str) -> Result<Self> {
        let mut invocation = if target.remote() {
            let step = format!("{}step {}", guard::GUARD, target.remote_command(args)?);
            target.ssh(&format!("exec /bin/sh -c {}", guard::quote(&step)))?
        } else {
            target.docker(args)?
        };
        // The open input is what keeps a guarded command running.
        if target.remote() {
            invocation.stdin_piped();
        }
        match invocation {
            Invocation::Local(mut command) => {
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
                let mut child = command
                    .spawn()
                    .map_err(|_| target.failure(failure::Kind::Other, Some(action), ""))?;
                Ok(Self {
                    stdout: child.stdout.take().map(|pipe| Box::new(pipe) as Pipe),
                    stderr: child.stderr.take().map(|pipe| Box::new(pipe) as Pipe),
                    process: Process::Child(child),
                })
            }
            Invocation::Remote { script, .. } => {
                let lease = target.lease.as_ref().context("Select a saved SSH host")?;
                let options = ExecOptions {
                    stdin: true,
                    stderr: StderrMode::Pipe,
                };
                let mut exec = lease
                    .exec(&script, options)
                    .await
                    .map_err(|e| failure::Failure::from_ssh(e, Some(action)))?;
                Ok(Self {
                    stdout: exec.stdout.take(),
                    stderr: exec.stderr.take(),
                    process: Process::Exec(exec),
                })
            }
        }
    }

    /// Call after both outputs ended. `Ok` holds the exit code of a failure.
    pub(super) async fn wait(&mut self) -> Result<Result<(), Option<i32>>, SshError> {
        Ok(match &mut self.process {
            Process::Child(child) => match child.wait().await {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(status.code()),
                Err(_) => Err(None),
            },
            Process::Exec(exec) => match exec.wait().await? {
                Exit::Code(0) => Ok(()),
                // 255 means an SSH failure only for the OpenSSH client.
                Exit::Code(255) => Err(Some(1)),
                Exit::Code(code) => Err(i32::try_from(code).ok()),
                Exit::Signal(_) | Exit::Unknown => Err(None),
            },
        })
    }
}

/// Returns once the feed had no reader for [`GRACE`].
async fn unwatched(mut readers: watch::Receiver<usize>) {
    loop {
        if readers.wait_for(|n| *n == 0).await.is_err() {
            return;
        }
        match timeout(GRACE, readers.wait_for(|n| *n > 0)).await {
            Ok(Ok(_)) => {}
            _ => return,
        }
    }
}

struct Session {
    feed: Feed<LogLine>,
    /// By the index of a line's container. Empty for one container.
    names: Vec<String>,
    host: String,
    engine: String,
    ids: Vec<ContainerId>,
    /// Ends the processes before their grace period.
    stop: watch::Sender<bool>,
    /// Processes not yet dropped.
    live: watch::Sender<usize>,
}

/// Streams with the request that each answers.
type Sessions = Vec<(String, Arc<Session>)>;

/// The running log streams by request, so that a reloaded page finds its lines
/// again. The newest of a request is the last one.
static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(Mutex::default);
/// Held while the streams of a host are counted and started.
static STARTING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

fn sessions() -> std::sync::MutexGuard<'static, Sessions> {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

fn starting(host: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut all = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    all.entry(host.into()).or_default().clone()
}

/// Removes this session, but not one that replaced it.
fn retire(session: &Arc<Session>) {
    sessions().retain(|(_, known)| !Arc::ptr_eq(known, session));
}

/// Before `ids` are streamed: ends the streams without a reader that show one of
/// these containers, and on a server all such streams if the host has no room.
/// Returns whether any was ended, once their processes are dropped.
async fn make_room(host: &str, engine: &str, ids: &[ContainerId], remote: bool) -> Result<bool> {
    let running = |all: &Sessions| -> usize {
        let of_host = all.iter().filter(|(_, s)| s.host == host);
        of_host.map(|(_, s)| *s.live.borrow()).sum()
    };
    let unread = |s: &Session| *s.feed.readers().borrow() == 0;
    let mut ended = Vec::new();
    let full = {
        let mut all = sessions();
        all.retain(|(_, s)| {
            let same = s.engine == engine && s.ids.iter().any(|id| ids.contains(id));
            let end = same && unread(s);
            if end {
                ended.push(s.clone());
            }
            !end
        });
        if remote && running(&all) + ids.len() > HOST_SESSIONS {
            all.retain(|(_, s)| {
                let end = s.host == host && unread(s);
                if end {
                    ended.push(s.clone());
                }
                !end
            });
        }
        remote && running(&all) + ids.len() > HOST_SESSIONS
    };
    for session in &ended {
        session.stop.send_replace(true);
        let _ = session.live.subscribe().wait_for(|n| *n == 0).await;
    }
    ensure!(
        !full,
        "Too many containers have open logs on this host. Close a log view, or show fewer containers."
    );
    Ok(!ended.is_empty())
}

impl Manager {
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) async fn logs(
        &self,
        store: &Store,
        host: Option<Endpoint>,
        req: LogsRequest,
    ) -> Result<Reader<LogLine>> {
        Ok(self.follow_logs(store, host, req, None).await?.0)
    }

    /// With `from`, a running stream of the same request is continued from that
    /// line. Also answers with the containers' names.
    async fn follow_logs(
        &self,
        store: &Store,
        host: Option<Endpoint>,
        req: LogsRequest,
        from: Option<u64>,
    ) -> Result<(Reader<LogLine>, Vec<String>)> {
        ensure!(
            (1..=CONTAINERS).contains(&req.containers.len()),
            "Choose between 1 and {CONTAINERS} containers"
        );
        ensure!(
            req.tail <= TAIL_LIMIT,
            "Show at most {TAIL_LIMIT} earlier lines"
        );
        let ids = req.containers.iter().map(|id| ContainerId::parse(id));
        let ids = ids.collect::<Result<Vec<_>>>()?;
        // Printed again here, so that only our own text reaches the CLI.
        let since = req
            .since
            .as_deref()
            .map(|time| {
                moment(time)
                    .and_then(Since::at)
                    .context("Invalid start time")
            })
            .transpose()?;
        let target = open(self, store, host).await?;
        let tail = req.tail.to_string();
        let engine = engine_key(self, &target)?;
        let key = serde_json::to_string(&(&engine, &ids, &tail, &since, req.follow))?;
        if from.is_some()
            && let Some((_, session)) = sessions().iter().rfind(|(known, _)| *known == key)
        {
            return Ok((session.feed.read(from), session.names.clone()));
        }
        let registry = Arc::as_ptr(&self.registry) as usize;
        let host = serde_json::to_string(&(registry, &target.host))?;
        let gate = starting(&host);
        let _starting = gate.lock().await;
        let freed = make_room(&host, &engine, &ids, target.remote()).await?;
        let deadline = Instant::now() + FREEING;
        // One listing names all of them. A single one the page knows.
        let names = match ids.len() {
            1 => Vec::new(),
            _ => names_of(&target, &ids).await,
        };
        let mut processes = Vec::new();
        for id in &ids {
            let mut args = vec!["container", "logs", "--timestamps", "--tail", &tail];
            if req.follow {
                args.push("--follow");
            }
            if let Some(since) = &since {
                args.extend(["--since", since.as_str()]);
            }
            args.push(id.as_str());
            processes.push(loop {
                match Streaming::start(&target, &args, FAILED).await {
                    Err(_) if freed && Instant::now() < deadline => {
                        tokio::time::sleep(BATCH).await;
                    }
                    started => break started?,
                }
            });
        }
        let session = Arc::new(Session {
            feed: Feed::new(FEED),
            names: names.clone(),
            host,
            engine,
            stop: watch::Sender::new(false),
            live: watch::Sender::new(ids.len()),
            ids,
        });
        let reader = session.feed.read(None);
        sessions().push((key, session.clone()));
        let registry = self.registry.clone();
        tokio::spawn(async move {
            let _keep = registry;
            let readers = session.feed.readers();
            let mut stop = session.stop.subscribe();
            tokio::select! {
                () = unwatched(readers.clone()) => {}
                _ = stop.wait_for(|stop| *stop) => {}
                () = async {
                    let end = produce(&target, processes, &session.feed).await;
                    session.live.send_replace(0);
                    // A stream that broke is not found again.
                    if end.code != "done" {
                        retire(&session);
                    }
                    session.feed.close(end);
                    unwatched(readers.clone()).await;
                } => {}
            }
            // The select has dropped the processes.
            session.live.send_replace(0);
            retire(&session);
        });
        Ok((reader, names))
    }
}

/// The Compose service or the name of each container, else the start of its ID.
async fn names_of(target: &Target, ids: &[ContainerId]) -> Vec<String> {
    let args = [
        "container",
        "ls",
        "--all",
        "--no-trunc",
        "--format",
        super::listing::CONTAINERS,
    ];
    let listed = timeout(Duration::from_secs(20), target.read(&args, false)).await;
    let rows = match listed {
        Ok(Ok(text)) => super::listing::containers(&text).rows,
        _ => Vec::new(),
    };
    ids.iter()
        .map(|id| match rows.iter().find(|row| row.id == *id) {
            Some(row) => {
                let service = row.service.as_ref().map(|s| s.as_str());
                logline::clean(service.unwrap_or(&row.name)).0
            }
            None => id.as_str()[..12].into(),
        })
        .collect()
}

/// Reads one output to its end. It waits only for the producer, which never
/// waits for a page.
async fn read_lines(
    mut pipe: Pipe,
    container: usize,
    stream: Source,
    out: mpsc::Sender<Vec<LogLine>>,
    last: Arc<Mutex<Vec<u8>>>,
) {
    let mut lines = logline::Lines::default();
    let mut chunk = vec![0; 16 * 1024];
    let parse = |raw: &logline::RawLine| LogLine::parse(container, stream, raw);
    while let Ok(read @ 1..) = pipe.read(&mut chunk).await {
        if stream == Source::Stderr {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            last.extend_from_slice(&chunk[..read]);
            let excess = last.len().saturating_sub(TAIL_BYTES);
            last.drain(..excess);
        }
        let parsed: Vec<_> = lines.push(&chunk[..read]).iter().map(parse).collect();
        if !parsed.is_empty() && out.send(parsed).await.is_err() {
            return;
        }
    }
    if let Some(raw) = lines.finish() {
        let _ = out.send(vec![parse(&raw)]).await;
    }
}

/// Push the lines of all processes into the feed until they end.
async fn produce(target: &Target, mut processes: Vec<Streaming>, feed: &Feed<LogLine>) -> End {
    let (out, mut lines) = mpsc::channel(16);
    let mut readers = JoinSet::new();
    let mut tails = Vec::new();
    for (container, process) in processes.iter_mut().enumerate() {
        let last = Arc::new(Mutex::new(Vec::new()));
        let pipes = [
            (process.stdout.take(), Source::Stdout),
            (process.stderr.take(), Source::Stderr),
        ];
        for (pipe, stream) in pipes {
            if let Some(pipe) = pipe {
                let (out, last) = (out.clone(), last.clone());
                readers.spawn(read_lines(pipe, container, stream, out, last));
            }
        }
        tails.push(last);
    }
    drop(out);
    let flush = |pending: &mut Vec<LogLine>| {
        logline::order(pending);
        for line in pending.drain(..) {
            let bytes = line.text.len() + OVERHEAD;
            feed.push(line, bytes);
        }
    };
    let mut pending = Vec::new();
    let mut due = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = sleep_until(due), if !pending.is_empty() => flush(&mut pending),
            more = lines.recv() => {
                let Some(more) = more else { break };
                if pending.is_empty() {
                    due = Instant::now() + BATCH;
                }
                pending.extend(more);
                if pending.len() >= BATCH_LINES {
                    flush(&mut pending);
                }
            }
        }
    }
    flush(&mut pending);
    for (process, last) in processes.iter_mut().zip(tails) {
        match process.wait().await {
            Err(_) => return End::new("closed", LOST),
            Ok(Ok(())) => {}
            Ok(Err(code)) => {
                let last = last.lock().unwrap_or_else(|e| e.into_inner());
                let text = failure::tail(&last, false);
                let kind = failure::classify_logs(target.remote(), code, &text);
                if target.remote() && code == Some(255) {
                    return End::new("closed", LOST);
                }
                let shown = target.failure(kind, Some(FAILED), "");
                return End::new(kind.code(), shown.to_string());
            }
        }
    }
    End::new("done", "The log stream ended.")
}

/// `[stream, time, text, name]`, as the page gets a line.
type Wire = (&'static str, Option<Since>, String, String);

fn wire(line: LogLine, names: &[String]) -> Wire {
    let stream = match line.stream {
        Source::Stdout => "o",
        Source::Stderr => "e",
    };
    let mut text = line.text;
    if line.cut {
        text.push('…');
    }
    let name = names.get(line.container).cloned().unwrap_or_default();
    (stream, line.time, text, name)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Logs {
        host: Option<Endpoint>,
        containers: Vec<String>,
        tail: Option<u32>,
        since: Option<String>,
        follow: Option<bool>,
        /// The number of the next line the page misses.
        from: Option<u64>,
    },
    Stats {
        host: Option<Endpoint>,
    },
}

async fn handle(State(app): State<App>, bytes: Bytes) -> Response {
    if !app.docker.enabled {
        return error(StatusCode::FORBIDDEN, OFF);
    }
    let Ok(request) = serde_json::from_slice(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid Docker request");
    };
    // Signing in can ask, so it happens here, where the reply can say why it
    // failed. The page connects to what already runs.
    let ticket = match request {
        Request::Logs {
            host,
            containers,
            tail,
            since,
            follow,
            from,
        } => {
            let request = LogsRequest {
                containers,
                tail: tail.unwrap_or(TAIL),
                since,
                follow: follow.unwrap_or(true),
            };
            let opened = app.docker.follow_logs(&app.store, host, request, from);
            let (reader, names) = match opened.await {
                Ok(opened) => opened,
                Err(failed) => return refusal(&failed),
            };
            app.streams.issue(Access::Docker, move || {
                async move {
                    streams::frames(reader, move |batch| {
                        let items = batch.items.into_iter();
                        let batch = streams::Batch {
                            skipped: batch.skipped,
                            first: batch.first,
                            items: items.map(|line| wire(line, &names)).collect(),
                        };
                        streams::lines("log", &batch)
                    })
                }
                .boxed()
            })
        }
        Request::Stats { host } => {
            let reader = match app.docker.stats(&app.store, host).await {
                Ok(reader) => reader,
                Err(failed) => return refusal(&failed),
            };
            app.streams.issue(Access::Docker, move || {
                async move { super::stats::frames(reader) }.boxed()
            })
        }
    };
    match ticket {
        Some(ticket) => Json(ticket).into_response(),
        None => error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many open streams. Close one and retry.",
        ),
    }
}

/// The end of a stream whose command failed.
pub(super) fn ended(target: &Target, code: Option<i32>, stderr: &str, action: &str) -> End {
    if target.remote() && code == Some(255) {
        return End::new("closed", LOST);
    }
    let kind = failure::classify(target.remote(), code, stderr);
    let shown = target.failure(kind, Some(action), stderr);
    End::new(kind.code(), shown.to_string())
}

#[cfg(all(test, unix))]
pub(super) mod tests {
    use super::*;
    use crate::docker::tests::Local;

    /// A CLI on this device. `$HOME` holds what a case wants from it.
    pub(crate) const FAKE: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin
echo "$*" >>"$HOME/calls"
case "$*" in
--version) echo "Docker version 29.1.0, build 0"; exit;;
"context inspect"*) echo "default plain unix:///var/run/docker.sock"; exit;;
*" version "*) echo '["29.1.0","Engine"]'; exit;;
esac
shift 2
hold() { echo $$ >"$HOME/pid"; exec sleep 30; }
case "$*" in
"container logs "*) . "$HOME/logs";;
"container ls"*) ;;
"stats --no-trunc "*) . "$HOME/stats";;
"exec -it "*) . "$HOME/exec";;
*) exit 9;;
esac
"#;

    pub(crate) fn id() -> String {
        "a".repeat(64)
    }

    /// The engine with what `file` does.
    pub(crate) async fn fake(file: &str, script: &str) -> Local {
        let docker = Local::new(FAKE, &[]).await;
        std::fs::write(docker.home.path().join(file), script).unwrap();
        docker
    }

    /// The process that the fake left running is gone.
    pub(crate) async fn stopped(docker: &Local) {
        let pid = std::fs::read_to_string(docker.home.path().join("pid")).unwrap();
        let path = format!("/proc/{}/status", pid.trim());
        crate::ssh::testing::eventually("the command ended", move || {
            std::fs::read_to_string(&path).map_or(true, |status| status.contains("State:\tZ"))
        })
        .await;
    }

    fn started(docker: &Local, command: &str) -> usize {
        docker
            .calls()
            .lines()
            .filter(|l| l.contains(command))
            .count()
    }

    fn request(follow: bool) -> LogsRequest {
        LogsRequest {
            containers: vec![id()],
            tail: 500,
            since: Some("2026-12-25T06:00:00+01:00".into()),
            follow,
        }
    }

    async fn all(reader: &mut Reader<LogLine>) -> Vec<String> {
        let mut texts = Vec::new();
        while let Some(batch) = reader.next().await {
            texts.extend(batch.items.into_iter().map(|line| line.text));
        }
        texts
    }

    #[tokio::test]
    async fn logs_put_both_streams_in_order_and_end() {
        let script = "printf '2026-12-25T06:00:02Z two\\n2026-12-25T06:00:04Z four\\n'
            printf '2026-12-25T06:00:01Z one\\n2026-12-25T06:00:03Z \\033[31mthree\\n' >&2";
        let docker = fake("logs", script).await;
        let store = &docker.lab.store;
        let logs = docker.manager.logs(store, None, request(false)).await;
        let mut reader = logs.unwrap();
        assert_eq!(all(&mut reader).await, ["one", "two", "three", "four"]);
        assert_eq!(reader.end().unwrap().code, "done");
        let line = format!(
            "container logs --timestamps --tail 500 --since 2026-12-25T05:00:00.000000000Z {}",
            id()
        );
        assert!(docker.calls().contains(&line), "{}", docker.calls());
    }

    #[tokio::test]
    async fn a_log_flood_is_bounded_and_found_again_by_line_number() {
        let script =
            "awk 'BEGIN { for (i = 0; i < 60000; i++) print \"2026-12-25T06:00:00Z line\", i }'
            hold";
        let docker = fake("logs", script).await;
        let store = &docker.lab.store;
        let manager = &docker.manager;
        let mut reader = manager.logs(store, None, request(true)).await.unwrap();
        // The command is not held up by a page that does not read.
        crate::ssh::testing::eventually("the flood ended", || {
            docker.home.path().join("pid").exists()
        })
        .await;
        tokio::time::sleep(BATCH * 4).await;
        let (mut next, mut skipped) = (0, 0);
        while next < 60000 {
            let batch = reader.next().await.unwrap();
            skipped += batch.skipped;
            next = batch.first + batch.items.len() as u64;
        }
        assert!(skipped > 0, "the feed kept everything");

        // A reload: the old reader goes, a new one asks from its line.
        drop(reader);
        let again = manager.follow_logs(store, None, request(true), Some(59_990));
        let mut reader = again.await.unwrap().0;
        let batch = reader.next().await.unwrap();
        assert_eq!(
            (batch.first, batch.skipped, batch.items.len()),
            (59_990, 0, 10)
        );
        assert_eq!(started(&docker, "container logs"), 1);
        drop(reader);
        stopped(&docker).await;
    }

    #[tokio::test]
    async fn logs_over_ssh_run_guarded_and_end_with_the_last_reader() {
        use crate::ssh::testing::{
            Account, Lab, Piece, Reply, Server, eventually, options, secret,
        };
        let server = Server::start(Account::password("right")).await;
        let (lines, pieces) = mpsc::channel(4);
        let follow = Reply {
            stdin: true,
            ..Reply::stream(pieces)
        };
        server.on_exec(move |line| {
            if line.contains(":rs-termix-engine") {
                Reply::text(":rs-termix-engine\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n[\"29.1.0\",\"Engine\"]\n")
            } else {
                follow.clone()
            }
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let _user = lab.answer(|_| Some(secret("right", false)));
        let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
        let endpoint = Some(Endpoint::from(&host));
        let logs = manager.logs(&lab.store, endpoint, request(true)).await;
        let mut reader = logs.unwrap();
        let line = b"2026-12-25T06:00:01Z over ssh\n".to_vec();
        lines.send(Piece::Out(line)).await.unwrap();
        assert_eq!(reader.next().await.unwrap().items[0].text, "over ssh");
        let guarded =
            |l: &String| l.starts_with("exec exec /bin/sh -c ") && l.contains("step docker");
        assert!(server.log().iter().any(guarded), "{:?}", server.log());
        drop(reader);
        eventually("the command was ended", || {
            server.log().iter().any(|l| l.starts_with("eof "))
        })
        .await;
    }

    /// An SSH server with an engine, on which every log command does `logs`.
    async fn remote(
        logs: crate::ssh::testing::Reply,
    ) -> (
        crate::ssh::testing::Server,
        crate::ssh::testing::Lab,
        Manager,
        Option<Endpoint>,
    ) {
        use crate::ssh::testing::{Account, Lab, Reply, Server, options};
        let server = Server::start(Account::password("right")).await;
        server.max_sessions(10);
        server.on_exec(move |line| {
            if line.contains(":rs-termix-engine") {
                Reply::text(":rs-termix-engine\ndocker\ndocker\ndefault\nplain\nunix:///var/run/docker.sock\n[\"29.1.0\",\"Engine\"]\n")
            } else if line.contains("step docker") {
                logs.clone()
            } else {
                Reply::text("")
            }
        });
        let lab = Lab::new(options()).await;
        let host = lab.trusted(&server).await;
        let manager = Manager::new(&lab.db(), true).with_engine(lab.engine.clone());
        (server, lab, manager, Some(Endpoint::from(&host)))
    }

    fn many(first: usize, count: usize, tail: u32) -> LogsRequest {
        LogsRequest {
            containers: (first..first + count)
                .map(|n| format!("{n:064x}"))
                .collect(),
            tail,
            since: None,
            follow: true,
        }
    }

    #[tokio::test]
    async fn twenty_logs_over_ssh_can_be_asked_again_and_are_bounded() {
        use crate::ssh::testing::{End, Reply, secret};
        let hang = Reply {
            exit: End::Hang,
            ..Reply::text("")
        };
        let (_server, lab, manager, host) = remote(hang).await;
        let _user = lab.answer(|_| Some(secret("right", false)));
        let store = &lab.store;
        let first = manager.logs(store, host.clone(), many(0, 20, 500)).await;
        drop(first.unwrap());
        // Another tail at once, well within the grace period.
        let again = manager.logs(store, host.clone(), many(0, 20, 1000)).await;
        let _again = again.map_err(|e| e.to_string()).unwrap();
        // A second view would take what terminals need.
        let more = manager.logs(store, host.clone(), many(100, 17, 500)).await;
        let refused = more.err().unwrap().to_string();
        assert!(refused.contains("Close a log view"), "{refused}");
        let (target, args) = (open(&manager, store, host).await.unwrap(), ["ps"]);
        assert!(Streaming::start(&target, &args, FAILED).await.is_ok());
    }

    #[tokio::test]
    async fn a_command_that_exits_255_over_ssh_is_not_a_lost_connection() {
        use crate::ssh::testing::{Reply, secret};
        let mut reply = Reply::text("");
        reply.exit = crate::ssh::testing::End::Code(255);
        let (_server, lab, manager, host) = remote(reply).await;
        let _user = lab.answer(|_| Some(secret("right", false)));
        let logs = manager.logs(&lab.store, host, request(true)).await;
        let mut reader = logs.unwrap();
        all(&mut reader).await;
        let end = reader.end().unwrap();
        assert_ne!(end.code, "closed", "{}", end.message);
    }

    #[tokio::test]
    async fn the_routes_check_requests_and_send_the_frames_of_the_page() {
        use crate::tests::{call, state_at};
        use axum::http::StatusCode;
        use serde_json::json;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let row = format!(
            r#"["{}","1.50%","1MiB / 2MiB","1kB / 2kB","0B / 0B","3"]"#,
            id()
        );
        let docker = fake("logs", "printf '2026-12-25T06:00:01Z one\\n'").await;
        let stats = format!("echo '{row}'; hold");
        std::fs::write(docker.home.path().join("stats"), stats).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.sqlite3");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (mut app, token) = state_at(&path, false).await;
        app.streams = streams::Gateway::new(crate::switches(false, true, false));
        let off = crate::router(app.clone());
        app.docker = docker.manager;
        let on = crate::router(app.clone());
        let exec = json!({"container": id()});
        let logs = json!({"kind": "logs", "containers": [id()], "follow": false});
        for (url, body) in [("/api/docker/streams", &logs), ("/api/docker/exec", &exec)] {
            let post =
                |router, token, body| async move { call(router, token, "POST", url, body).await.0 };
            let wrong = post(&on, "wrong", body.clone()).await;
            assert_eq!(wrong, StatusCode::UNAUTHORIZED);
            let disabled = post(&off, &token, body.clone()).await;
            assert_eq!(disabled, StatusCode::FORBIDDEN);
            let mut extra = body.clone();
            extra["command"] = json!("id");
            let extra = post(&on, &token, extra).await;
            assert_eq!(extra, StatusCode::BAD_REQUEST);
        }
        for bad in [json!([]), json!(["-f"])] {
            let body = json!({"kind": "logs", "containers": bad});
            let (status, _) = call(&on, &token, "POST", "/api/docker/streams", body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let (status, _) = call(&on, &token, "POST", "/api/docker/exec", exec).await;
        assert_eq!(status, StatusCode::OK);

        // The socket needs the address that this listener has.
        app.authority = address.to_string();
        let served = crate::router(app.clone());
        tokio::spawn(async move { axum::serve(listener, served).await });
        let stats = json!({"kind": "stats"});
        for (body, wanted) in [
            (
                logs,
                r#""lines":[["o","2026-12-25T06:00:01.000000000Z","one",""]]"#.to_owned(),
            ),
            (
                stats,
                format!(
                    r#"{{"type":"stats","items":[{{"id":"{}","cpu":1.5,"memory":[1048576,2097152],"network":[1000,2000],"block":[0,0],"pids":3}}]}}"#,
                    id()
                ),
            ),
        ] {
            let request = axum::http::Request::post("/api/docker/streams")
                .header("host", address.to_string())
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let router = crate::router(app.clone());
            let reply = tower::ServiceExt::oneshot(router, request).await.unwrap();
            assert_eq!(reply.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
            let ticket: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let id = ticket["id"].as_str().unwrap();
            let ticket = ticket["ticket"].as_str().unwrap();
            let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
            let upgrade = format!(
                "GET /api/stream/{id} HTTP/1.1\r\nhost: {address}\r\norigin: http://{address}\r\n\
                 connection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\n\
                 sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            );
            socket.write_all(upgrade.as_bytes()).await.unwrap();
            // One masked text frame, with a mask of zeros.
            let mut frame = vec![0x81, 0x80 | ticket.len() as u8, 0, 0, 0, 0];
            frame.extend_from_slice(ticket.as_bytes());
            let mut seen = Vec::new();
            while !seen.ends_with(b"\r\n\r\n") {
                seen.push(socket.read_u8().await.unwrap());
            }
            assert!(seen.starts_with(b"HTTP/1.1 101"));
            socket.write_all(&frame).await.unwrap();
            let read = async {
                while !String::from_utf8_lossy(&seen).contains(&wanted) {
                    seen.push(socket.read_u8().await.unwrap());
                }
            };
            timeout(Duration::from_secs(20), read)
                .await
                .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&seen)));
        }
    }

    #[tokio::test]
    async fn a_failed_log_command_names_no_output() {
        let script = "echo 'password=hunter2' >&2
            echo 'Error response from daemon: No such container: a' >&2; exit 1";
        let docker = fake("logs", script).await;
        let store = &docker.lab.store;
        let logs = docker.manager.logs(store, None, request(true)).await;
        let mut reader = logs.unwrap();
        all(&mut reader).await;
        let end = reader.end().unwrap();
        assert_eq!(end.code, "no-container");
        assert!(!end.message.contains("hunter2"), "{}", end.message);
    }
}
