//! Multiplexed NDJSON JSON-RPC client over stdio pipes.
//!
//! Wire format (matching `Zeroframe.Host/RpcDispatcher.cs`):
//! - Requests: `{"id":"1","method":"...","params":...}\n` (`params` omitted when null)
//! - Replies:  `{"id":"1","result":...}\n` or `{"id":"1","error":{"code":"...","message":"..."}}\n`
//! - Events:   `{"event":"...","payload":...}\n`

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::spawn::{SpawnError, SpawnedHost, spawn_trusted_host};

/// Maximum accepted NDJSON message size (16 MiB) to bound reader memory.
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

const STDERR_TAIL_BYTES: usize = 16 * 1024;
const HOST_CLOSED_MESSAGE: &str = "The Zeroframe host closed unexpectedly.";

/// Structured error returned by the host or transport layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn host_closed() -> Self {
        Self::internal(HOST_CLOSED_MESSAGE)
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// Asynchronous event pushed by the host without a corresponding request.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcEvent {
    pub event: String,
    pub payload: Value,
}

/// Callback invoked immediately on the reader/dispatch thread when a host event arrives.
pub type EventHandler = Arc<dyn Fn(RpcEvent) + Send + Sync>;

/// Shared event fan-out supporting both push callbacks (`set_event_handler`) and
/// channel subscribers (`subscribe_events`).
#[derive(Default)]
pub(crate) struct EventHub {
    inner: Mutex<EventHubInner>,
}

#[derive(Default)]
struct EventHubInner {
    handler: Option<EventHandler>,
    subscribers: Vec<mpsc::Sender<RpcEvent>>,
}

impl EventHub {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_handler(&self, handler: Option<EventHandler>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.handler = handler;
    }

    pub(crate) fn subscribe(&self) -> mpsc::Receiver<RpcEvent> {
        let (tx, rx) = mpsc::channel();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.subscribers.push(tx);
        rx
    }

    pub(crate) fn emit(&self, event: RpcEvent) {
        let handler = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut live = Vec::with_capacity(guard.subscribers.len());
            let mut active = Vec::with_capacity(guard.subscribers.len());
            for tx in guard.subscribers.drain(..) {
                if tx.send(event.clone()).is_ok() {
                    live.push(tx);
                }
            }
            guard.subscribers = live;
            active.extend(guard.handler.iter().cloned());
            active.pop()
        };
        // Invoke callback outside the mutex so handlers may issue RPCs or update subscriptions.
        if let Some(cb) = handler {
            cb(event);
        }
    }
}

/// Abstract RPC transport implemented by both `StdioRpcClient` and `MockRpcClient`.
pub trait RpcTransport: Send + Sync {
    fn call_raw(&self, method: &str, params: Value) -> Result<Value, RpcError>;

    fn set_event_handler(&self, handler: Option<EventHandler>);

    fn subscribe_events(&self) -> mpsc::Receiver<RpcEvent>;

    fn shutdown(&self, timeout: Duration) -> Result<(), String>;
}

/// Calls an RPC method with serialized `params` and deserializes its result into `R`.
pub fn call<P: Serialize, R: DeserializeOwned>(
    transport: &dyn RpcTransport,
    method: &str,
    params: &P,
) -> Result<R, RpcError> {
    let raw_params = serde_json::to_value(params)
        .map_err(|e| RpcError::new("invalidParams", format!("failed to serialize params: {e}")))?;
    let raw_result = transport.call_raw(method, raw_params)?;
    serde_json::from_value(raw_result)
        .map_err(|e| RpcError::internal(format!("failed to decode reply for `{method}`: {e}")))
}

/// Calls a parameterless RPC method and deserializes its result into `R`.
pub fn call_no_params<R: DeserializeOwned>(
    transport: &dyn RpcTransport,
    method: &str,
) -> Result<R, RpcError> {
    let raw_result = transport.call_raw(method, Value::Null)?;
    serde_json::from_value(raw_result)
        .map_err(|e| RpcError::internal(format!("failed to decode reply for `{method}`: {e}")))
}

/// Calls an RPC method with serialized `params` that returns no value (`result: null`).
pub fn call_void<P: Serialize>(
    transport: &dyn RpcTransport,
    method: &str,
    params: &P,
) -> Result<(), RpcError> {
    let raw_params = serde_json::to_value(params)
        .map_err(|e| RpcError::new("invalidParams", format!("failed to serialize params: {e}")))?;
    let _ = transport.call_raw(method, raw_params)?;
    Ok(())
}

/// Calls a parameterless RPC method that returns no value (`result: null`).
pub fn call_void_no_params(transport: &dyn RpcTransport, method: &str) -> Result<(), RpcError> {
    let _ = transport.call_raw(method, Value::Null)?;
    Ok(())
}

type PendingMap = HashMap<String, mpsc::SyncSender<Result<Value, RpcError>>>;

/// Multiplexed JSON-RPC client backed by a child `zeroframe.exe host --stdio` process
/// (or arbitrary `Read`/`Write` streams in unit tests).
pub struct StdioRpcClient {
    writer: Mutex<Option<BufWriter<Box<dyn Write + Send>>>>,
    pending: Arc<Mutex<PendingMap>>,
    closed: Arc<AtomicBool>,
    next_id: AtomicU64,
    events: Arc<EventHub>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
    stderr_thread: Mutex<Option<JoinHandle<()>>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    host: Mutex<Option<SpawnedHost>>,
}

impl StdioRpcClient {
    /// Resolves and spawns the trusted sibling `zeroframe.exe host --stdio` host process.
    pub fn spawn() -> Result<Self, SpawnError> {
        let host = spawn_trusted_host()?;
        Self::from_spawned(host)
    }

    /// Wraps an already-spawned `SpawnedHost` into a multiplexed RPC client.
    pub fn from_spawned(mut host: SpawnedHost) -> Result<Self, SpawnError> {
        let stdin = host
            .take_stdin()
            .ok_or_else(|| SpawnError::Win32("spawned host missing stdin handle".into()))?;
        let stdout = host
            .take_stdout()
            .ok_or_else(|| SpawnError::Win32("spawned host missing stdout handle".into()))?;
        let stderr = host.take_stderr();

        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_thread = stderr.map(|mut err_pipe| {
            let tail = Arc::clone(&stderr_tail);
            thread::Builder::new()
                .name("zeroframe-rpc-stderr".into())
                .spawn(move || drain_stderr(&mut err_pipe, &tail))
                .expect("spawn stderr drain thread")
        });

        let client = Self::build(
            Box::new(stdout),
            Box::new(stdin),
            Some(host),
            stderr_thread,
            stderr_tail,
        );
        Ok(client)
    }

    /// Constructs a client over arbitrary `Read` and `Write` streams (used by unit tests).
    pub fn from_streams<R, W>(reader: R, writer: W) -> Self
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Self::build(
            Box::new(reader),
            Box::new(writer),
            None,
            None,
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    fn build(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        host: Option<SpawnedHost>,
        stderr_thread: Option<JoinHandle<()>>,
        stderr_tail: Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let events = Arc::new(EventHub::new());

        let reader_pending = Arc::clone(&pending);
        let reader_closed = Arc::clone(&closed);
        let reader_events = Arc::clone(&events);

        let reader_thread = thread::Builder::new()
            .name("zeroframe-rpc-reader".into())
            .spawn(move || {
                reader_loop(reader, &reader_pending, &reader_closed, &reader_events);
            })
            .expect("spawn rpc reader thread");

        Self {
            writer: Mutex::new(Some(BufWriter::new(writer))),
            pending,
            closed,
            next_id: AtomicU64::new(1),
            events,
            reader_thread: Mutex::new(Some(reader_thread)),
            stderr_thread: Mutex::new(stderr_thread),
            stderr_tail,
            host: Mutex::new(host),
        }
    }

    /// Returns the captured tail of child stderr output (UTF-8 lossy), useful for diagnostics.
    pub fn stderr_output(&self) -> String {
        let guard = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&guard).into_owned()
    }
}

impl RpcTransport for StdioRpcClient {
    fn call_raw(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(RpcError::host_closed());
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed).to_string();
        let req = if params.is_null() {
            json!({ "id": id, "method": method })
        } else {
            json!({ "id": id, "method": method, "params": params })
        };

        let wire = serde_json::to_string(&req).map_err(|e| {
            RpcError::new("invalidParams", format!("failed to serialize request: {e}"))
        })?;
        if wire.len() > MAX_LINE_BYTES {
            return Err(RpcError::new(
                "invalidParams",
                format!("request exceeds maximum line length of {MAX_LINE_BYTES} bytes"),
            ));
        }

        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::Acquire) {
                return Err(RpcError::host_closed());
            }
            map.insert(id.clone(), tx);
        }

        let write_result = {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_mut() {
                Some(w) => w
                    .write_all(wire.as_bytes())
                    .and_then(|()| w.write_all(b"\n"))
                    .and_then(|()| w.flush()),
                None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin closed")),
            }
        };

        if write_result.is_err() {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&id);
            return Err(RpcError::host_closed());
        }

        rx.recv().unwrap_or_else(|_| Err(RpcError::host_closed()))
    }

    fn set_event_handler(&self, handler: Option<EventHandler>) {
        self.events.set_handler(handler);
    }

    fn subscribe_events(&self) -> mpsc::Receiver<RpcEvent> {
        self.events.subscribe()
    }

    fn shutdown(&self, timeout: Duration) -> Result<(), String> {
        // 1. Close stdin pipe immediately so the C# host cancels reads and drains mutations cleanly.
        {
            let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }

        let mut shutdown_err: Option<String> = None;

        // 2. Wait for the child process to exit cleanly, killing only if the timeout expires.
        let host = {
            let mut guard = self.host.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(host) = host {
            match host.wait_timeout(timeout) {
                Ok(Some(_code)) => {}
                Ok(None) => {
                    let _ = host.kill();
                    let _ = host.wait_timeout(Duration::from_secs(2));
                    shutdown_err = Some(format!(
                        "Zeroframe host did not exit within {} ms and was terminated.",
                        timeout.as_millis()
                    ));
                }
                Err(e) => {
                    let _ = host.kill();
                    shutdown_err = Some(format!("failed waiting for Zeroframe host exit: {e}"));
                }
            }
            drop(host);
        }

        // 3. Join background reader and stderr threads so all OS handles are released.
        let reader = {
            let mut guard = self.reader_thread.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(handle) = reader {
            let _ = handle.join();
        }
        let stderr = {
            let mut guard = self.stderr_thread.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(handle) = stderr {
            let _ = handle.join();
        }

        match shutdown_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl Drop for StdioRpcClient {
    fn drop(&mut self) {
        let _ = self.shutdown(Duration::from_secs(5));
    }
}

enum ReadLineStatus {
    Line(Vec<u8>),
    Eof,
    TooLong,
    Io,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> ReadLineStatus {
    // Allow one extra byte prior to stripping a trailing `\r` so an exact `limit`-byte payload
    // terminated with CRLF (`\r\n`) succeeds.
    let raw_limit = limit.saturating_add(1);
    let mut line = Vec::new();
    loop {
        let chunk = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return ReadLineStatus::Io,
        };
        if chunk.is_empty() {
            if line.is_empty() {
                return ReadLineStatus::Eof;
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return if line.len() > limit {
                ReadLineStatus::TooLong
            } else {
                ReadLineStatus::Line(line)
            };
        }

        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            if line.len() + nl > raw_limit {
                reader.consume(nl + 1);
                return ReadLineStatus::TooLong;
            }
            line.extend_from_slice(&chunk[..nl]);
            reader.consume(nl + 1);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return if line.len() > limit {
                ReadLineStatus::TooLong
            } else {
                ReadLineStatus::Line(line)
            };
        }

        if line.len() + chunk.len() > raw_limit {
            let n = chunk.len();
            reader.consume(n);
            return ReadLineStatus::TooLong;
        }
        line.extend_from_slice(chunk);
        let n = chunk.len();
        reader.consume(n);
    }
}

fn reader_loop(
    reader: Box<dyn Read + Send>,
    pending: &Mutex<PendingMap>,
    closed: &AtomicBool,
    events: &EventHub,
) {
    let mut buf = BufReader::new(reader);
    while let ReadLineStatus::Line(raw) = read_bounded_line(&mut buf, MAX_LINE_BYTES) {
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }

        let value: Value = match serde_json::from_slice(&raw) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let Some(obj) = value.as_object() else {
            continue;
        };

        if let Some(event_name) = obj.get("event").and_then(Value::as_str) {
            let payload = obj.get("payload").cloned().unwrap_or(Value::Null);
            events.emit(RpcEvent {
                event: event_name.to_owned(),
                payload,
            });
            continue;
        }

        if let Some(id) = obj.get("id").and_then(Value::as_str) {
            let reply = if let Some(err_obj) = obj.get("error").and_then(Value::as_object) {
                let code = err_obj
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("internal")
                    .to_owned();
                let message = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown host error.")
                    .to_owned();
                Err(RpcError { code, message })
            } else {
                Ok(obj.get("result").cloned().unwrap_or(Value::Null))
            };

            let tx = {
                let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(id)
            };
            if let Some(tx) = tx {
                let _ = tx.send(reply);
            }
        }
    }

    // Fail every remaining caller cleanly on EOF or transport error.
    let waiters: Vec<_> = {
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        closed.store(true, Ordering::Release);
        map.drain().map(|(_, tx)| tx).collect()
    };
    for tx in waiters {
        let _ = tx.send(Err(RpcError::host_closed()));
    }
}

fn drain_stderr(stderr: &mut dyn Read, tail: &Mutex<Vec<u8>>) {
    let mut chunk = [0u8; 4096];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                guard.extend_from_slice(&chunk[..n]);
                if guard.len() > STDERR_TAIL_BYTES {
                    let drop_count = guard.len() - STDERR_TAIL_BYTES;
                    guard.drain(..drop_count);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Pure-std in-memory byte pipe implementing `Read` and `Write` for deterministic tests.
    struct PipeReader {
        rx: mpsc::Receiver<Vec<u8>>,
        buf: VecDeque<u8>,
    }

    struct PipeWriter {
        tx: mpsc::Sender<Vec<u8>>,
    }

    fn mem_pipe() -> (PipeReader, PipeWriter) {
        let (tx, rx) = mpsc::channel();
        (
            PipeReader {
                rx,
                buf: VecDeque::new(),
            },
            PipeWriter { tx },
        )
    }

    impl Read for PipeReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            while self.buf.is_empty() {
                match self.rx.recv() {
                    Ok(chunk) => self.buf.extend(chunk),
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.buf.len());
            for slot in &mut out[..n] {
                *slot = self.buf.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.tx
                .send(data.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))?;
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn concurrent_multiplexing_events_large_payloads_and_errors() {
        let (client_read, mut server_write) = mem_pipe();
        let (server_read, client_write) = mem_pipe();

        let server = thread::spawn(move || {
            let mut reader = BufReader::new(server_read);
            let mut held: Option<String> = None;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let req: Value = serde_json::from_str(line.trim()).unwrap();
                let id = req["id"].as_str().unwrap().to_owned();
                let method = req["method"].as_str().unwrap();
                match method {
                    "slow" => {
                        // Hold reply until "fast" arrives so replies return out of order.
                        held = Some(id);
                    }
                    "fast" => {
                        let ev = json!({
                            "event": "apply.progress",
                            "payload": { "batchId": "b1", "index": 0, "total": 1, "tweakId": "t1", "status": "done", "message": null }
                        });
                        writeln!(server_write, "{ev}").unwrap();
                        writeln!(
                            server_write,
                            "{}",
                            json!({ "id": id, "result": { "fast": true } })
                        )
                        .unwrap();
                        if let Some(slow_id) = held.take() {
                            writeln!(
                                server_write,
                                "{}",
                                json!({ "id": slow_id, "result": { "slow": true } })
                            )
                            .unwrap();
                        }
                    }
                    "large" => {
                        let big = "x".repeat(128 * 1024);
                        writeln!(
                            server_write,
                            "{}",
                            json!({ "id": id, "result": { "blob": big } })
                        )
                        .unwrap();
                    }
                    "fail" => {
                        writeln!(
                            server_write,
                            "{}",
                            json!({ "id": id, "error": { "code": "needsAdmin", "message": "Admin required." } })
                        )
                        .unwrap();
                    }
                    _ => {}
                }
                line.clear();
            }
        });

        let client = Arc::new(StdioRpcClient::from_streams(client_read, client_write));
        let rx_events = client.subscribe_events();
        let pushed = Arc::new(Mutex::new(Vec::new()));
        let pushed_cb = Arc::clone(&pushed);
        client.set_event_handler(Some(Arc::new(move |ev| {
            pushed_cb.lock().unwrap().push(ev);
        })));

        // Issue slow call on background thread, then fast call on main thread.
        let c_slow = Arc::clone(&client);
        let slow_handle = thread::spawn(move || c_slow.call_raw("slow", Value::Null));
        // Brief yield so "slow" hits the server first.
        thread::sleep(Duration::from_millis(20));

        let fast_res = client.call_raw("fast", Value::Null).expect("fast reply");
        assert_eq!(fast_res["fast"], true);

        let slow_res = slow_handle.join().unwrap().expect("slow reply");
        assert_eq!(slow_res["slow"], true);

        // Verify event reached both subscriber channel and push callback.
        let ev = rx_events
            .recv_timeout(Duration::from_secs(2))
            .expect("channel event");
        assert_eq!(ev.event, "apply.progress");
        assert_eq!(pushed.lock().unwrap().len(), 1);

        // >64 KiB payload round-trip.
        let large_res = client.call_raw("large", Value::Null).expect("large reply");
        assert_eq!(large_res["blob"].as_str().unwrap().len(), 128 * 1024);

        // Structured error reply.
        let err = client.call_raw("fail", Value::Null).unwrap_err();
        assert_eq!(err.code, "needsAdmin");
        assert_eq!(err.message, "Admin required.");

        client.shutdown(Duration::from_secs(2)).expect("shutdown");
        server.join().unwrap();
    }

    #[test]
    fn unexpected_eof_fails_all_pending_callers_cleanly() {
        let (client_read, server_write) = mem_pipe();
        let (server_read, client_write) = mem_pipe();

        let server = thread::spawn(move || {
            let mut reader = BufReader::new(server_read);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            // Drop server_write immediately without replying to simulate host crash.
            drop(server_write);
        });

        let client = StdioRpcClient::from_streams(client_read, client_write);
        let err = client.call_raw("system.getInfo", Value::Null).unwrap_err();
        assert_eq!(err.code, "internal");
        assert_eq!(err.message, HOST_CLOSED_MESSAGE);

        // Subsequent calls after EOF fail immediately.
        let err2 = client.call_raw("system.getInfo", Value::Null).unwrap_err();
        assert_eq!(err2.code, "internal");

        client.shutdown(Duration::from_secs(1)).expect("shutdown");
        server.join().unwrap();
    }

    #[test]
    fn read_bounded_line_rejects_oversized_lines() {
        let data = vec![b'a'; 128];
        let mut cursor = io::Cursor::new(data);
        match read_bounded_line(&mut cursor, 64) {
            ReadLineStatus::TooLong => {}
            _ => panic!("expected TooLong"),
        }
    }

    #[test]
    fn read_bounded_line_accepts_exact_limit_crlf_and_rejects_limit_plus_one() {
        // Exact 64-byte payload with CRLF -> must succeed and strip `\r`.
        let mut exact_crlf = vec![b'x'; 64];
        exact_crlf.extend_from_slice(b"\r\n");
        let mut cursor = io::Cursor::new(exact_crlf);
        match read_bounded_line(&mut cursor, 64) {
            ReadLineStatus::Line(line) => assert_eq!(line, vec![b'x'; 64]),
            _ => panic!("expected exact-limit CRLF line to succeed"),
        }

        // Exact 64-byte payload with LF -> must succeed.
        let mut exact_lf = vec![b'y'; 64];
        exact_lf.push(b'\n');
        let mut cursor = io::Cursor::new(exact_lf);
        match read_bounded_line(&mut cursor, 64) {
            ReadLineStatus::Line(line) => assert_eq!(line, vec![b'y'; 64]),
            _ => panic!("expected exact-limit LF line to succeed"),
        }

        // 65-byte payload with LF -> must be rejected as TooLong.
        let mut over_lf = vec![b'z'; 65];
        over_lf.push(b'\n');
        let mut cursor = io::Cursor::new(over_lf);
        match read_bounded_line(&mut cursor, 64) {
            ReadLineStatus::TooLong => {}
            _ => panic!("expected limit+1 LF line to return TooLong"),
        }

        // 65-byte payload with CRLF -> must be rejected as TooLong.
        let mut over_crlf = vec![b'w'; 65];
        over_crlf.extend_from_slice(b"\r\n");
        let mut cursor = io::Cursor::new(over_crlf);
        match read_bounded_line(&mut cursor, 64) {
            ReadLineStatus::TooLong => {}
            _ => panic!("expected limit+1 CRLF line to return TooLong"),
        }
    }

    #[test]
    fn outbound_request_exceeding_max_line_bytes_rejected_before_write() {
        let (client_read, _server_write) = mem_pipe();
        let (server_read, client_write) = mem_pipe();
        let client = StdioRpcClient::from_streams(client_read, client_write);

        let huge = "a".repeat(MAX_LINE_BYTES + 1);
        let err = client
            .call_raw("plan.preview", json!({ "blob": huge }))
            .unwrap_err();
        assert_eq!(err.code, "invalidParams");

        // Drop server write end so the client's reader thread sees EOF on shutdown.
        drop(_server_write);
        client.shutdown(Duration::from_secs(1)).expect("shutdown");
        // Nothing should have been written to the wire.
        let mut received = Vec::new();
        let mut reader = server_read;
        reader.read_to_end(&mut received).unwrap();
        assert!(received.is_empty(), "oversized request must not be written");
    }
}
