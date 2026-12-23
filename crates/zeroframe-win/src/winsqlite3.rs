//! Dynamic loader and `SqliteBackend` / `SqliteConnection` implementation backed by Windows'
//! built-in `System32\winsqlite3.dll`.
//!
//! Zero C compilation (`cc`) is required: the DLL is loaded once via
//! `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` and every required SQLite C API symbol is
//! resolved via `GetProcAddress`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::slice;
use std::sync::OnceLock;

use windows::Win32::Foundation::{GetLastError, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{PCSTR, w};

use zeroframe_core::storage::sqlite_trait::{
    SQLITE_ERROR, SQLITE_MISMATCH, SQLITE_OK, SqliteBackend, SqliteConnection, SqliteError,
    SqliteRow, SqliteValue,
};

// SQLite step & type constants.
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;

const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;
const SQLITE_NULL: c_int = 5;

// SQLite open flags.
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;

// Special destructor sentinel instructing SQLite to make its own copy immediately.
const SQLITE_TRANSIENT: isize = -1;

// Opaque SQLite handle types.
#[repr(C)]
struct Sqlite3 {
    _private: [u8; 0],
}

#[repr(C)]
struct Sqlite3Stmt {
    _private: [u8; 0],
}

type SqliteExecCallback =
    unsafe extern "system" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;

#[allow(non_snake_case)]
struct WinSqliteApi {
    sqlite3_open_v2: unsafe extern "system" fn(
        filename: *const c_char,
        pp_db: *mut *mut Sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int,
    sqlite3_close_v2: unsafe extern "system" fn(db: *mut Sqlite3) -> c_int,
    sqlite3_exec: unsafe extern "system" fn(
        db: *mut Sqlite3,
        sql: *const c_char,
        callback: Option<SqliteExecCallback>,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int,
    sqlite3_prepare_v2: unsafe extern "system" fn(
        db: *mut Sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut Sqlite3Stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int,
    sqlite3_step: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt) -> c_int,
    sqlite3_finalize: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt) -> c_int,
    sqlite3_reset: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt) -> c_int,
    sqlite3_clear_bindings: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt) -> c_int,
    sqlite3_bind_null: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, index: c_int) -> c_int,
    sqlite3_bind_int64:
        unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, index: c_int, value: i64) -> c_int,
    sqlite3_bind_double:
        unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, index: c_int, value: f64) -> c_int,
    sqlite3_bind_text: unsafe extern "system" fn(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        value: *const c_char,
        n_bytes: c_int,
        destructor: isize,
    ) -> c_int,
    sqlite3_bind_blob: unsafe extern "system" fn(
        stmt: *mut Sqlite3Stmt,
        index: c_int,
        value: *const c_void,
        n_bytes: c_int,
        destructor: isize,
    ) -> c_int,
    sqlite3_column_count: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt) -> c_int,
    sqlite3_column_type: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> c_int,
    sqlite3_column_int64: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> i64,
    sqlite3_column_double: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> f64,
    sqlite3_column_text: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> *const u8,
    sqlite3_column_bytes: unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> c_int,
    sqlite3_column_blob:
        unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> *const c_void,
    sqlite3_column_name:
        unsafe extern "system" fn(stmt: *mut Sqlite3Stmt, col: c_int) -> *const c_char,
    sqlite3_busy_timeout: unsafe extern "system" fn(db: *mut Sqlite3, ms: c_int) -> c_int,
    sqlite3_changes: unsafe extern "system" fn(db: *mut Sqlite3) -> c_int,
    sqlite3_errcode: unsafe extern "system" fn(db: *mut Sqlite3) -> c_int,
    sqlite3_extended_errcode: unsafe extern "system" fn(db: *mut Sqlite3) -> c_int,
    sqlite3_errmsg: unsafe extern "system" fn(db: *mut Sqlite3) -> *const c_char,
    sqlite3_libversion: unsafe extern "system" fn() -> *const c_char,
    sqlite3_free: unsafe extern "system" fn(ptr: *mut c_void),
}

// SAFETY: `WinSqliteApi` only stores immutable function pointers into `winsqlite3.dll`, which is
// loaded once for the lifetime of the process and never unloaded.
unsafe impl Send for WinSqliteApi {}
unsafe impl Sync for WinSqliteApi {}

static WINSQLITE_API: OnceLock<Result<WinSqliteApi, SqliteError>> = OnceLock::new();

unsafe fn resolve_symbol<T: Copy>(module: HMODULE, name: &'static CStr) -> Result<T, SqliteError> {
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<usize>());
    // SAFETY: `module` is a valid loaded HMODULE and `name` is a NUL-terminated ASCII symbol name.
    let proc = unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast::<u8>())) };
    let Some(fp) = proc else {
        // SAFETY: `GetLastError` is always safe to call after a failed Win32 lookup.
        let err = unsafe { GetLastError() };
        return Err(SqliteError::from_code(
            SQLITE_ERROR,
            format!(
                "winsqlite3.dll is missing required export `{}` (Win32 error {})",
                name.to_string_lossy(),
                err.0
            ),
        ));
    };
    // SAFETY: Caller guarantees `T` matches the exact C ABI signature of the exported SQLite
    // symbol in `winsqlite3.dll`, and `fp` is a non-null function pointer from `GetProcAddress`.
    Ok(unsafe { std::mem::transmute_copy(&fp) })
}

fn load_api() -> Result<&'static WinSqliteApi, SqliteError> {
    let entry = WINSQLITE_API.get_or_init(|| {
        // SAFETY: Loading Windows' inbox `winsqlite3.dll` strictly from System32 prevents DLL
        // search-order hijacking; the module handle is intentionally leaked for process lifetime.
        let module =
            unsafe { LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map_err(|err| {
                    SqliteError::from_code(
                        SQLITE_ERROR,
                        format!("failed to load System32\\winsqlite3.dll: {err}"),
                    )
                })?;

        // SAFETY: Each symbol name below is paired with its exact SQLite C API signature from
        // `winsqlite3.h` (`SQLITE_APICALL` = `extern "system"`).
        unsafe {
            Ok(WinSqliteApi {
                sqlite3_open_v2: resolve_symbol(module, c"sqlite3_open_v2")?,
                sqlite3_close_v2: resolve_symbol(module, c"sqlite3_close_v2")?,
                sqlite3_exec: resolve_symbol(module, c"sqlite3_exec")?,
                sqlite3_prepare_v2: resolve_symbol(module, c"sqlite3_prepare_v2")?,
                sqlite3_step: resolve_symbol(module, c"sqlite3_step")?,
                sqlite3_finalize: resolve_symbol(module, c"sqlite3_finalize")?,
                sqlite3_reset: resolve_symbol(module, c"sqlite3_reset")?,
                sqlite3_clear_bindings: resolve_symbol(module, c"sqlite3_clear_bindings")?,
                sqlite3_bind_null: resolve_symbol(module, c"sqlite3_bind_null")?,
                sqlite3_bind_int64: resolve_symbol(module, c"sqlite3_bind_int64")?,
                sqlite3_bind_double: resolve_symbol(module, c"sqlite3_bind_double")?,
                sqlite3_bind_text: resolve_symbol(module, c"sqlite3_bind_text")?,
                sqlite3_bind_blob: resolve_symbol(module, c"sqlite3_bind_blob")?,
                sqlite3_column_count: resolve_symbol(module, c"sqlite3_column_count")?,
                sqlite3_column_type: resolve_symbol(module, c"sqlite3_column_type")?,
                sqlite3_column_int64: resolve_symbol(module, c"sqlite3_column_int64")?,
                sqlite3_column_double: resolve_symbol(module, c"sqlite3_column_double")?,
                sqlite3_column_text: resolve_symbol(module, c"sqlite3_column_text")?,
                sqlite3_column_bytes: resolve_symbol(module, c"sqlite3_column_bytes")?,
                sqlite3_column_blob: resolve_symbol(module, c"sqlite3_column_blob")?,
                sqlite3_column_name: resolve_symbol(module, c"sqlite3_column_name")?,
                sqlite3_busy_timeout: resolve_symbol(module, c"sqlite3_busy_timeout")?,
                sqlite3_changes: resolve_symbol(module, c"sqlite3_changes")?,
                sqlite3_errcode: resolve_symbol(module, c"sqlite3_errcode")?,
                sqlite3_extended_errcode: resolve_symbol(module, c"sqlite3_extended_errcode")?,
                sqlite3_errmsg: resolve_symbol(module, c"sqlite3_errmsg")?,
                sqlite3_libversion: resolve_symbol(module, c"sqlite3_libversion")?,
                sqlite3_free: resolve_symbol(module, c"sqlite3_free")?,
            })
        }
    });

    entry.as_ref().map_err(Clone::clone)
}

/// Returns the version string reported by `System32\winsqlite3.dll` (e.g. `"3.43.2"`).
pub fn lib_version() -> Result<String, SqliteError> {
    let api = load_api()?;
    // SAFETY: `sqlite3_libversion` returns a pointer to a static NUL-terminated UTF-8 string.
    let ptr = unsafe { (api.sqlite3_libversion)() };
    if ptr.is_null() {
        return Err(SqliteError::from_code(
            SQLITE_ERROR,
            "sqlite3_libversion returned null",
        ));
    }
    // SAFETY: Pointer is non-null and guaranteed NUL-terminated for process lifetime by SQLite.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    cstr.to_str()
        .map(str::to_owned)
        .map_err(|err| SqliteError::from_code(SQLITE_MISMATCH, format!("invalid UTF-8: {err}")))
}

/// [`SqliteBackend`] backed by Windows' built-in `winsqlite3.dll`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSqliteBackend;

impl WinSqliteBackend {
    pub const fn new() -> Self {
        Self
    }

    /// Opens a concrete [`WinSqliteConnection`] directly.
    pub fn open_connection(
        &self,
        path: &Path,
        read_only: bool,
    ) -> Result<WinSqliteConnection, SqliteError> {
        let api = load_api()?;
        let path_str = path.to_str().ok_or_else(|| {
            SqliteError::from_code(
                SQLITE_ERROR,
                format!("database path is not valid UTF-8: {}", path.display()),
            )
        })?;
        let c_path = CString::new(path_str).map_err(|_| {
            SqliteError::from_code(SQLITE_ERROR, "database path contains an interior NUL byte")
        })?;

        let flags = if read_only {
            SQLITE_OPEN_READONLY
        } else {
            SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE
        };

        let mut db: *mut Sqlite3 = ptr::null_mut();
        // SAFETY: `c_path` is a valid NUL-terminated UTF-8 path and `db` is a valid out-pointer.
        let rc = unsafe { (api.sqlite3_open_v2)(c_path.as_ptr(), &mut db, flags, ptr::null()) };
        if rc != SQLITE_OK {
            let err = if !db.is_null() {
                let err = read_db_error(api, db, rc);
                // SAFETY: SQLite allocates a connection handle even on most open failures; closing
                // it here prevents native memory leaks.
                unsafe { (api.sqlite3_close_v2)(db) };
                err
            } else {
                SqliteError::from_code(rc, format!("sqlite3_open_v2 failed with code {rc}"))
            };
            return Err(err);
        }

        if db.is_null() {
            return Err(SqliteError::from_code(
                SQLITE_ERROR,
                "sqlite3_open_v2 succeeded but returned a null handle",
            ));
        }

        Ok(WinSqliteConnection { api, db })
    }

    /// Opens an isolated in-memory database (`:memory:`).
    pub fn open_memory(&self) -> Result<WinSqliteConnection, SqliteError> {
        self.open_connection(Path::new(":memory:"), false)
    }
}

impl SqliteBackend for WinSqliteBackend {
    fn open(&self, path: &Path, read_only: bool) -> Result<Box<dyn SqliteConnection>, SqliteError> {
        self.open_connection(path, read_only)
            .map(|conn| Box::new(conn) as Box<dyn SqliteConnection>)
    }
}

/// An owned SQLite connection opened through `System32\winsqlite3.dll`.
pub struct WinSqliteConnection {
    api: &'static WinSqliteApi,
    db: *mut Sqlite3,
}

// SAFETY: `WinSqliteConnection` exclusively owns `self.db`, all mutating operations take `&mut self`
// preventing concurrent access without synchronization, and Windows' `winsqlite3.dll` is built in
// serialized/multi-thread mode (`SQLITE_THREADSAFE != 0`), allowing a handle to move across threads.
unsafe impl Send for WinSqliteConnection {}

impl Drop for WinSqliteConnection {
    fn drop(&mut self) {
        if !self.db.is_null() {
            // SAFETY: `self.db` is a live `sqlite3*` exclusively owned by `self`.
            unsafe { (self.api.sqlite3_close_v2)(self.db) };
            self.db = ptr::null_mut();
        }
    }
}

impl WinSqliteConnection {
    fn last_error(&self, fallback_code: c_int) -> SqliteError {
        read_db_error(self.api, self.db, fallback_code)
    }

    fn prepare(&mut self, sql: &str) -> Result<Option<PreparedStmt<'_>>, SqliteError> {
        if sql.as_bytes().contains(&0) {
            return Err(SqliteError::from_code(
                SQLITE_ERROR,
                "SQL statement contains an interior NUL byte",
            ));
        }
        let sql_len = c_int::try_from(sql.len()).map_err(|_| {
            SqliteError::from_code(SQLITE_ERROR, "SQL statement exceeds i32::MAX bytes")
        })?;

        let mut stmt: *mut Sqlite3Stmt = ptr::null_mut();
        let mut tail: *const c_char = ptr::null();
        let sql_ptr = if sql.is_empty() {
            c"".as_ptr()
        } else {
            sql.as_ptr().cast::<c_char>()
        };
        // SAFETY: `self.db` is a valid open connection, `sql_ptr` is non-null and valid for
        // `sql_len` UTF-8 bytes without NUL, and `stmt`/`tail` are valid out-pointers.
        let rc = unsafe {
            (self.api.sqlite3_prepare_v2)(self.db, sql_ptr, sql_len, &mut stmt, &mut tail)
        };
        if rc != SQLITE_OK {
            if !stmt.is_null() {
                // SAFETY: Defensive cleanup if SQLite returned a statement alongside an error.
                unsafe { (self.api.sqlite3_finalize)(stmt) };
            }
            return Err(self.last_error(rc));
        }

        if stmt.is_null() {
            return Ok(None);
        }

        Ok(Some(PreparedStmt { conn: self, stmt }))
    }

    /// Prepares `sql` and returns its result column names (empty for statements with no result set).
    pub fn column_names(&mut self, sql: &str) -> Result<Vec<String>, SqliteError> {
        let Some(stmt) = self.prepare(sql)? else {
            return Ok(Vec::new());
        };
        stmt.column_names()
    }
}

impl SqliteConnection for WinSqliteConnection {
    fn execute_batch(&mut self, sql: &str) -> Result<(), SqliteError> {
        let c_sql = CString::new(sql).map_err(|_| {
            SqliteError::from_code(SQLITE_ERROR, "SQL batch contains an interior NUL byte")
        })?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        // SAFETY: `self.db` is valid, `c_sql` is NUL-terminated UTF-8, callback is None, and
        // `errmsg` receives any SQLite-allocated error string which we free via `sqlite3_free`.
        let rc = unsafe {
            (self.api.sqlite3_exec)(self.db, c_sql.as_ptr(), None, ptr::null_mut(), &mut errmsg)
        };

        let owned_msg = if !errmsg.is_null() {
            // SAFETY: `errmsg` was allocated by `sqlite3_exec` and is NUL-terminated.
            let msg = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
            // SAFETY: SQLite documents that `errmsg` returned by `sqlite3_exec` must be freed with
            // `sqlite3_free`.
            unsafe { (self.api.sqlite3_free)(errmsg.cast::<c_void>()) };
            Some(msg)
        } else {
            None
        };

        if rc != SQLITE_OK {
            let mut err = self.last_error(rc);
            if let Some(msg) = owned_msg {
                err.message = msg;
            }
            return Err(err);
        }

        Ok(())
    }

    fn execute(&mut self, sql: &str, params: &[SqliteValue]) -> Result<usize, SqliteError> {
        let Some(mut stmt) = self.prepare(sql)? else {
            return Ok(0);
        };
        stmt.bind_all(params)?;
        loop {
            match stmt.step() {
                SQLITE_ROW => continue,
                SQLITE_DONE => break,
                rc => return Err(stmt.conn.last_error(rc)),
            }
        }
        // Drop the statement before reading changes so finalization completes cleanly.
        drop(stmt);
        // SAFETY: `self.db` is a valid open SQLite connection.
        let changed = unsafe { (self.api.sqlite3_changes)(self.db) };
        Ok(usize::try_from(changed).unwrap_or(0))
    }

    fn query_rows(
        &mut self,
        sql: &str,
        params: &[SqliteValue],
    ) -> Result<Vec<SqliteRow>, SqliteError> {
        let Some(mut stmt) = self.prepare(sql)? else {
            return Ok(Vec::new());
        };
        stmt.bind_all(params)?;
        let mut rows = Vec::new();
        loop {
            match stmt.step() {
                SQLITE_ROW => rows.push(stmt.read_row()?),
                SQLITE_DONE => break,
                rc => return Err(stmt.conn.last_error(rc)),
            }
        }
        Ok(rows)
    }

    fn begin_immediate(&mut self) -> Result<(), SqliteError> {
        self.execute_batch("BEGIN IMMEDIATE;")
    }

    fn commit(&mut self) -> Result<(), SqliteError> {
        self.execute_batch("COMMIT;")
    }

    fn rollback(&mut self) -> Result<(), SqliteError> {
        self.execute_batch("ROLLBACK;")
    }

    fn set_busy_timeout_ms(&mut self, timeout_ms: i32) -> Result<(), SqliteError> {
        let ms = timeout_ms.max(0);
        // SAFETY: `self.db` is a valid open SQLite connection.
        let rc = unsafe { (self.api.sqlite3_busy_timeout)(self.db, ms) };
        if rc != SQLITE_OK {
            return Err(self.last_error(rc));
        }
        Ok(())
    }
}

/// RAII wrapper around a `sqlite3_stmt*` that always calls `sqlite3_finalize` on drop.
struct PreparedStmt<'a> {
    conn: &'a mut WinSqliteConnection,
    stmt: *mut Sqlite3Stmt,
}

impl Drop for PreparedStmt<'_> {
    fn drop(&mut self) {
        if !self.stmt.is_null() {
            // SAFETY: `self.stmt` is owned by this guard and finalized once before `conn` can drop.
            unsafe { (self.conn.api.sqlite3_finalize)(self.stmt) };
            self.stmt = ptr::null_mut();
        }
    }
}

impl PreparedStmt<'_> {
    #[allow(dead_code)]
    fn reset_and_clear(&mut self) -> Result<(), SqliteError> {
        // SAFETY: `self.stmt` is a live prepared statement.
        let rc = unsafe { (self.conn.api.sqlite3_reset)(self.stmt) };
        if rc != SQLITE_OK {
            return Err(self.conn.last_error(rc));
        }
        // SAFETY: `self.stmt` is a live prepared statement.
        let rc = unsafe { (self.conn.api.sqlite3_clear_bindings)(self.stmt) };
        if rc != SQLITE_OK {
            return Err(self.conn.last_error(rc));
        }
        Ok(())
    }

    fn bind_all(&mut self, params: &[SqliteValue]) -> Result<(), SqliteError> {
        let api = self.conn.api;
        for (idx0, value) in params.iter().enumerate() {
            let idx = c_int::try_from(idx0 + 1).map_err(|_| {
                SqliteError::from_code(SQLITE_ERROR, "parameter index exceeds i32::MAX")
            })?;
            let rc = match value {
                SqliteValue::Null => {
                    // SAFETY: `self.stmt` is a valid prepared statement.
                    unsafe { (api.sqlite3_bind_null)(self.stmt, idx) }
                }
                SqliteValue::Integer(n) => {
                    // SAFETY: `self.stmt` is a valid prepared statement.
                    unsafe { (api.sqlite3_bind_int64)(self.stmt, idx, *n) }
                }
                SqliteValue::Real(v) => {
                    // SAFETY: `self.stmt` is a valid prepared statement.
                    unsafe { (api.sqlite3_bind_double)(self.stmt, idx, *v) }
                }
                SqliteValue::Text(s) => {
                    if s.as_bytes().contains(&0) {
                        return Err(SqliteError::from_code(
                            SQLITE_ERROR,
                            format!("TEXT parameter {idx} contains an interior NUL byte"),
                        ));
                    }
                    let len = c_int::try_from(s.len()).map_err(|_| {
                        SqliteError::from_code(
                            SQLITE_ERROR,
                            format!("TEXT parameter {idx} exceeds i32::MAX bytes"),
                        )
                    })?;
                    // Rust slice pointers are always non-null (even when empty), which ensures
                    // SQLite binds an empty string `""` rather than SQL `NULL`.
                    let ptr = if s.is_empty() {
                        c"".as_ptr()
                    } else {
                        s.as_ptr().cast::<c_char>()
                    };
                    // SAFETY: `ptr` is valid for `len` UTF-8 bytes and `SQLITE_TRANSIENT` causes
                    // SQLite to copy the bytes immediately.
                    unsafe { (api.sqlite3_bind_text)(self.stmt, idx, ptr, len, SQLITE_TRANSIENT) }
                }
                SqliteValue::Blob(bytes) => {
                    let len = c_int::try_from(bytes.len()).map_err(|_| {
                        SqliteError::from_code(
                            SQLITE_ERROR,
                            format!("BLOB parameter {idx} exceeds i32::MAX bytes"),
                        )
                    })?;
                    // Valid non-null pointer even for empty slices so SQLite binds `X''`, not `NULL`.
                    let ptr = if bytes.is_empty() {
                        c"".as_ptr().cast::<c_void>()
                    } else {
                        bytes.as_ptr().cast::<c_void>()
                    };
                    // SAFETY: `ptr` is non-null and valid for `len` bytes; `SQLITE_TRANSIENT`
                    // instructs SQLite to copy the buffer before returning.
                    unsafe { (api.sqlite3_bind_blob)(self.stmt, idx, ptr, len, SQLITE_TRANSIENT) }
                }
            };
            if rc != SQLITE_OK {
                return Err(self.conn.last_error(rc));
            }
        }
        Ok(())
    }

    fn step(&mut self) -> c_int {
        // SAFETY: `self.stmt` is a valid prepared statement.
        unsafe { (self.conn.api.sqlite3_step)(self.stmt) }
    }

    fn column_names(&self) -> Result<Vec<String>, SqliteError> {
        let api = self.conn.api;
        // SAFETY: `self.stmt` is a valid prepared statement.
        let count = unsafe { (api.sqlite3_column_count)(self.stmt) };
        if count <= 0 {
            return Ok(Vec::new());
        }
        let mut names = Vec::with_capacity(count as usize);
        for col in 0..count {
            // SAFETY: `col` is in `0..count` on a live prepared statement.
            let ptr = unsafe { (api.sqlite3_column_name)(self.stmt, col) };
            if ptr.is_null() {
                names.push(String::new());
            } else {
                // SAFETY: SQLite guarantees a valid NUL-terminated UTF-8 string until reset/finalize.
                let name = unsafe { CStr::from_ptr(ptr) }
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|err| {
                        SqliteError::from_code(
                            SQLITE_MISMATCH,
                            format!("column {col} name is invalid UTF-8: {err}"),
                        )
                    })?;
                names.push(name);
            }
        }
        Ok(names)
    }

    fn read_row(&self) -> Result<SqliteRow, SqliteError> {
        let api = self.conn.api;
        // SAFETY: `self.stmt` is positioned on a valid row (`SQLITE_ROW`).
        let count = unsafe { (api.sqlite3_column_count)(self.stmt) };
        let mut values = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for col in 0..count {
            // SAFETY: `col` is in `0..count` on a current result row.
            let col_type = unsafe { (api.sqlite3_column_type)(self.stmt, col) };
            let value = match col_type {
                SQLITE_NULL => SqliteValue::Null,
                SQLITE_INTEGER => {
                    // SAFETY: Current row column `col` is INTEGER.
                    SqliteValue::Integer(unsafe { (api.sqlite3_column_int64)(self.stmt, col) })
                }
                SQLITE_FLOAT => {
                    // SAFETY: Current row column `col` is FLOAT.
                    SqliteValue::Real(unsafe { (api.sqlite3_column_double)(self.stmt, col) })
                }
                SQLITE_TEXT => {
                    // SQLite recommends calling `sqlite3_column_text` before `sqlite3_column_bytes`.
                    // SAFETY: `self.stmt` is positioned on a valid row and `col` is in range.
                    let ptr = unsafe { (api.sqlite3_column_text)(self.stmt, col) };
                    if ptr.is_null() {
                        // SAFETY: `self.conn.db` is a live SQLite connection; distinguish OOM from empty text.
                        let err = unsafe { (api.sqlite3_errcode)(self.conn.db) };
                        if err != SQLITE_OK && err != SQLITE_ROW && err != SQLITE_DONE {
                            return Err(self.conn.last_error(err));
                        }
                        SqliteValue::Text(String::new())
                    } else {
                        // SAFETY: Same live row/column; returns byte length of UTF-8 text.
                        let len = unsafe { (api.sqlite3_column_bytes)(self.stmt, col) };
                        if len <= 0 {
                            SqliteValue::Text(String::new())
                        } else {
                            // SAFETY: `ptr` is valid for `len` bytes until the next `step`/`finalize`.
                            let bytes = unsafe { slice::from_raw_parts(ptr, len as usize) };
                            let text =
                                std::str::from_utf8(bytes)
                                    .map(str::to_owned)
                                    .map_err(|err| {
                                        SqliteError::from_code(
                                            SQLITE_MISMATCH,
                                            format!("column {col} contains invalid UTF-8: {err}"),
                                        )
                                    })?;
                            SqliteValue::Text(text)
                        }
                    }
                }
                SQLITE_BLOB => {
                    // SAFETY: `self.stmt` is positioned on a valid row and `col` is in range.
                    let ptr = unsafe { (api.sqlite3_column_blob)(self.stmt, col) };
                    if ptr.is_null() {
                        // SAFETY: `self.conn.db` is a live SQLite connection; distinguish OOM from empty blob.
                        let err = unsafe { (api.sqlite3_errcode)(self.conn.db) };
                        if err != SQLITE_OK && err != SQLITE_ROW && err != SQLITE_DONE {
                            return Err(self.conn.last_error(err));
                        }
                        SqliteValue::Blob(Vec::new())
                    } else {
                        // SAFETY: Same live row/column; returns byte length of the BLOB.
                        let len = unsafe { (api.sqlite3_column_bytes)(self.stmt, col) };
                        if len <= 0 {
                            SqliteValue::Blob(Vec::new())
                        } else {
                            // SAFETY: `ptr` is valid for `len` bytes until the next `step`/`finalize`.
                            let bytes =
                                unsafe { slice::from_raw_parts(ptr.cast::<u8>(), len as usize) };
                            SqliteValue::Blob(bytes.to_vec())
                        }
                    }
                }
                other => {
                    return Err(SqliteError::from_code(
                        SQLITE_MISMATCH,
                        format!("unexpected SQLite column type {other} at column {col}"),
                    ));
                }
            };
            values.push(value);
        }
        Ok(SqliteRow::new(values))
    }
}

fn read_db_error(api: &WinSqliteApi, db: *mut Sqlite3, fallback_code: c_int) -> SqliteError {
    // SAFETY: `db` is a non-null `sqlite3*` passed by a caller that still owns it.
    let code = unsafe { (api.sqlite3_errcode)(db) };
    // SAFETY: Same live `sqlite3*`.
    let ext = unsafe { (api.sqlite3_extended_errcode)(db) };
    // SAFETY: Same live `sqlite3*`; returns a valid NUL-terminated UTF-8 message string.
    let msg_ptr = unsafe { (api.sqlite3_errmsg)(db) };

    let message = if msg_ptr.is_null() {
        format!("SQLite error {fallback_code}")
    } else {
        // SAFETY: `msg_ptr` is non-null and NUL-terminated for the lifetime of this call.
        unsafe { CStr::from_ptr(msg_ptr).to_string_lossy().into_owned() }
    };

    let primary = if code != SQLITE_OK {
        code
    } else {
        fallback_code & 0xFF
    };
    let extended = if ext != SQLITE_OK { ext } else { fallback_code };
    SqliteError::new(primary, extended, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroframe_core::storage::sqlite_trait::SqliteConnectionExt;

    #[test]
    fn loads_system_winsqlite3_and_reports_version() {
        let ver = lib_version().expect("System32\\winsqlite3.dll should load");
        assert!(
            ver.starts_with("3."),
            "expected SQLite 3.x version string, got `{ver}`"
        );
    }

    #[test]
    fn roundtrips_all_value_types_transactions_and_empty_values() {
        let backend = WinSqliteBackend::new();
        let mut conn = backend.open_memory().expect("open :memory:");
        conn.set_busy_timeout_ms(1_000).expect("busy_timeout");

        conn.execute_batch(
            "CREATE TABLE items (
                id   INTEGER PRIMARY KEY,
                i    INTEGER,
                r    REAL,
                t    TEXT,
                b    BLOB,
                n    TEXT
            );",
        )
        .expect("create table");

        conn.begin_immediate().expect("begin");
        let changed = conn
            .execute(
                "INSERT INTO items (id, i, r, t, b, n) VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
                &[
                    SqliteValue::Integer(1),
                    SqliteValue::Integer(-42_000_000_000),
                    SqliteValue::Real(3.5),
                    SqliteValue::Text("hello \u{2713}".to_string()),
                    SqliteValue::Blob(vec![0, 1, 2, 255]),
                    SqliteValue::Null,
                ],
            )
            .expect("insert row 1");
        assert_eq!(changed, 1);

        // Verify empty string and empty blob are NOT bound as NULL.
        conn.execute(
            "INSERT INTO items (id, i, r, t, b, n) VALUES (?1, ?2, ?3, ?4, ?5, ?6);",
            &[
                SqliteValue::Integer(2),
                SqliteValue::Integer(0),
                SqliteValue::Real(0.0),
                SqliteValue::Text(String::new()),
                SqliteValue::Blob(Vec::new()),
                SqliteValue::Null,
            ],
        )
        .expect("insert row 2");
        conn.commit().expect("commit");

        let cols = conn
            .column_names("SELECT id, t, b FROM items;")
            .expect("column names");
        assert_eq!(cols, vec!["id", "t", "b"]);

        let rows = conn
            .query_rows("SELECT id, i, r, t, b, n FROM items ORDER BY id;", &[])
            .expect("select");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get_i64(1).unwrap(), -42_000_000_000);
        assert!((rows[0].get_f64(2).unwrap() - 3.5).abs() < f64::EPSILON);
        assert_eq!(rows[0].get_string(3).unwrap(), "hello \u{2713}");
        assert_eq!(rows[0].get_blob(4).unwrap(), vec![0, 1, 2, 255]);
        assert!(rows[0].is_null(5));

        assert_eq!(rows[1].get_string(3).unwrap(), "");
        assert_eq!(rows[1].get_blob(4).unwrap(), Vec::<u8>::new());
        assert!(rows[1].is_null(5));

        // Verify rollback discards uncommitted writes.
        conn.begin_immediate().expect("begin 2");
        conn.execute("DELETE FROM items;", &[]).expect("delete");
        conn.rollback().expect("rollback");
        let count = conn
            .query_scalar_i64("SELECT COUNT(*) FROM items;", &[])
            .expect("count");
        assert_eq!(count, Some(2));
    }

    #[test]
    fn rejects_interior_nul_bytes_and_failed_open_cleans_up() {
        let backend = WinSqliteBackend::new();
        let mut conn = backend.open_memory().expect("open :memory:");
        assert!(conn.execute_batch("SELECT 1;\0SELECT 2;").is_err());
        assert!(
            conn.execute("SELECT ?1;\0", &[SqliteValue::Integer(1)])
                .is_err()
        );
        assert!(
            conn.execute("SELECT ?1;", &[SqliteValue::Text("a\0b".to_string())])
                .is_err()
        );

        let missing = std::env::temp_dir().join("zeroframe-nonexistent-dir-999999\\db.sqlite");
        let err = backend.open(&missing, true).err().expect("should fail");
        assert!(err.is_access_error(), "expected CANTOPEN, got {err}");
    }
}
