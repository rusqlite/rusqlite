use std::ffi::{NulError, c_char, c_int};
use std::path::PathBuf;
use std::{error, fmt, str};

use crate::types::{FromSqlError, Type};
use crate::{Result, errmsg_to_string, ffi};

// Just to keep MSRV low
macro_rules! cfg_select {
    ({ $($tt:tt)* }) => {{
        $crate::cfg_select! { $($tt)* }
    }};
    (_ => { $($output:tt)* }) => {
        $($output)*
    };
    (
        $cfg:meta => $output:tt
        $($( $rest:tt )+)?
    ) => {{
        #[cfg($cfg)]
        cfg_select! { _ => $output }
        $(
            #[cfg(not($cfg))]
            cfg_select! { $($rest)+ }
        )?
    }}
}

/// Enum listing possible errors from rusqlite.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// An error from an underlying SQLite call.
    SqliteFailure(ffi::Error, Option<String>),

    /// Error reported when attempting to open a connection when SQLite was
    /// configured to allow single-threaded use only.
    SqliteSingleThreadedMode,

    /// Error when the value of a particular column is requested, but it cannot
    /// be converted to the requested Rust type.
    FromSqlConversionFailure(usize, Type, Box<dyn error::Error + Send + Sync + 'static>),

    /// Error when SQLite gives us an integral value outside the range of the
    /// requested type (e.g., trying to get the value 1000 into a `u8`).
    /// The associated `usize` is the column index,
    /// and the associated `i64` is the value returned by SQLite.
    IntegralValueOutOfRange(usize, i64),

    /// Error converting a string to UTF-8.
    Utf8Error(usize, str::Utf8Error),

    /// Error converting a string to a C-compatible string because it contained
    /// an embedded nul.
    NulError(NulError),

    /// Error when using SQL named parameters and passing a parameter name not
    /// present in the SQL.
    InvalidParameterName(String),

    /// Error converting a file path to a string.
    InvalidPath(PathBuf),

    /// Error returned when an [`execute`](crate::Connection::execute) call
    /// returns rows.
    ExecuteReturnedResults,

    /// Error when a query that was expected to return at least one row (e.g.,
    /// for [`query_row`](crate::Connection::query_row)) did not return any.
    QueryReturnedNoRows,

    /// Error when a query that was expected to return only one row (e.g.,
    /// for [`query_one`](crate::Connection::query_one)) did return more than one.
    QueryReturnedMoreThanOneRow,

    /// Error when the value of a particular column is requested, but the index
    /// is out of range for the statement.
    InvalidColumnIndex(usize),

    /// Error when the value of a named column is requested, but no column
    /// matches the name for the statement.
    InvalidColumnName(String),

    /// Error when the value of a particular column is requested, but the type
    /// of the result in that column cannot be converted to the requested
    /// Rust type.
    InvalidColumnType(usize, String, Type),

    /// Error when a query that was expected to insert one row did not insert
    /// any or insert many.
    StatementChangedRows(usize),

    /// Error returned by:
    /// - [`functions::Context::get`](crate::functions::Context::get) when the
    ///   function argument cannot be converted to the requested type.
    /// - or [`vtab::Values::get`](crate::vtab::Values::get) when the filter
    ///   argument cannot be converted to the requested type.
    #[cfg(any(feature = "functions", feature = "vtab"))]
    InvalidParameterType(usize, Type),

    /// An error case available for implementors of custom user functions (e.g.,
    /// [`create_scalar_function`](crate::Connection::create_scalar_function)).
    #[cfg(feature = "functions")]
    UserFunctionError(Box<dyn error::Error + Send + Sync + 'static>),

    /// Error available for the implementors of the
    /// [`ToSql`](crate::types::ToSql) trait.
    ToSqlConversionFailure(Box<dyn error::Error + Send + Sync + 'static>),

    /// Empty or comment only SQL
    Empty,
    /// Error when the SQL is not a `SELECT`, is not read-only.
    InvalidQuery,

    /// An error case available for implementors of custom modules (e.g.,
    /// [`create_module`](crate::Connection::create_module)).
    #[cfg(feature = "vtab")]
    ModuleError(String),

    /// An unwinding panic occurs in a UDF (user-defined function).
    UnwindingPanic,

    /// An error returned when
    /// [`Context::get_aux`](crate::functions::Context::get_aux) attempts to
    /// retrieve data of a different type than what had been stored using
    /// [`Context::set_aux`](crate::functions::Context::set_aux).
    #[cfg(feature = "functions")]
    GetAuxWrongType,

    /// Error when the SQL contains multiple statements.
    MultipleStatement,
    /// Error when the number of bound parameters does not match the number of
    /// parameters in the query. The first `usize` is how many parameters were
    /// given, the 2nd is how many were expected.
    InvalidParameterCount(usize, usize),

    /// Returned from various functions in the Blob IO positional API. For
    /// example,
    /// [`Blob::raw_read_at_exact`](crate::blob::Blob::raw_read_at_exact) will
    /// return it if the blob has insufficient data.
    #[cfg(feature = "blob")]
    BlobSizeError,
    /// Error referencing a specific token in the input SQL
    SqlInputError {
        /// error code
        error: ffi::Error,
        /// error message
        msg: String,
        /// SQL input
        sql: String,
        /// byte offset of the start of invalid token
        offset: c_int,
    },
    /// Loadable extension initialization error
    #[cfg(feature = "loadable_extension")]
    InitError(ffi::InitError),
    /// Error when the schema of a particular database is requested, but the
    /// index is out of range.
    InvalidDatabaseIndex(usize),
    /// Pointer passed to SQLite
    #[cfg(feature = "pointer")]
    PointerMustBePassedByValue,
    /// An error returned when
    /// [`Connection::get_clientdata`](crate::Connection::get_clientdata) attempts to
    /// retrieve data of a different type than what had been stored using
    /// [`Connection::set_clientdata`](crate::Connection::set_clientdata).
    PointerWrongType,
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::SqliteFailure(e1, s1), Self::SqliteFailure(e2, s2)) => e1 == e2 && s1 == s2,
            (Self::SqliteSingleThreadedMode, Self::SqliteSingleThreadedMode) => true,
            (Self::IntegralValueOutOfRange(i1, n1), Self::IntegralValueOutOfRange(i2, n2)) => {
                i1 == i2 && n1 == n2
            }
            (Self::Utf8Error(i1, e1), Self::Utf8Error(i2, e2)) => i1 == i2 && e1 == e2,
            (Self::NulError(e1), Self::NulError(e2)) => e1 == e2,
            (Self::InvalidParameterName(n1), Self::InvalidParameterName(n2)) => n1 == n2,
            (Self::InvalidPath(p1), Self::InvalidPath(p2)) => p1 == p2,
            (Self::ExecuteReturnedResults, Self::ExecuteReturnedResults) => true,
            (Self::QueryReturnedNoRows, Self::QueryReturnedNoRows) => true,
            (Self::QueryReturnedMoreThanOneRow, Self::QueryReturnedMoreThanOneRow) => true,
            (Self::InvalidColumnIndex(i1), Self::InvalidColumnIndex(i2)) => i1 == i2,
            (Self::InvalidColumnName(n1), Self::InvalidColumnName(n2)) => n1 == n2,
            (Self::InvalidColumnType(i1, n1, t1), Self::InvalidColumnType(i2, n2, t2)) => {
                i1 == i2 && t1 == t2 && n1 == n2
            }
            (Self::StatementChangedRows(n1), Self::StatementChangedRows(n2)) => n1 == n2,
            #[cfg(any(feature = "functions", feature = "vtab"))]
            (Self::InvalidParameterType(i1, t1), Self::InvalidParameterType(i2, t2)) => {
                i1 == i2 && t1 == t2
            }
            (Self::Empty, Self::Empty) => true,
            (Self::InvalidQuery, Self::InvalidQuery) => true,
            #[cfg(feature = "vtab")]
            (Self::ModuleError(s1), Self::ModuleError(s2)) => s1 == s2,
            (Self::UnwindingPanic, Self::UnwindingPanic) => true,
            #[cfg(feature = "functions")]
            (Self::GetAuxWrongType, Self::GetAuxWrongType) => true,
            (Self::InvalidParameterCount(i1, n1), Self::InvalidParameterCount(i2, n2)) => {
                i1 == i2 && n1 == n2
            }
            #[cfg(feature = "blob")]
            (Self::BlobSizeError, Self::BlobSizeError) => true,
            (
                Self::SqlInputError {
                    error: e1,
                    msg: m1,
                    sql: s1,
                    offset: o1,
                },
                Self::SqlInputError {
                    error: e2,
                    msg: m2,
                    sql: s2,
                    offset: o2,
                },
            ) => e1 == e2 && m1 == m2 && s1 == s2 && o1 == o2,
            #[cfg(feature = "loadable_extension")]
            (Self::InitError(e1), Self::InitError(e2)) => e1 == e2,
            (Self::InvalidDatabaseIndex(i1), Self::InvalidDatabaseIndex(i2)) => i1 == i2,
            #[cfg(feature = "pointer")]
            (Self::PointerMustBePassedByValue, Self::PointerMustBePassedByValue) => true,
            (Self::PointerWrongType, Self::PointerWrongType) => true,
            (..) => false,
        }
    }
}

impl From<str::Utf8Error> for Error {
    #[cold]
    fn from(err: str::Utf8Error) -> Self {
        Self::Utf8Error(UNKNOWN_COLUMN, err)
    }
}

impl From<NulError> for Error {
    #[cold]
    fn from(err: NulError) -> Self {
        Self::NulError(err)
    }
}

const UNKNOWN_COLUMN: usize = usize::MAX;

/// The conversion isn't precise, but it's convenient to have it
/// to allow use of `get_raw(…).as_…()?` in callbacks that take `Error`.
impl From<FromSqlError> for Error {
    #[cold]
    fn from(err: FromSqlError) -> Self {
        // The error type requires index and type fields, but they aren't known
        // in this context.
        match err {
            FromSqlError::OutOfRange(val) => Self::IntegralValueOutOfRange(UNKNOWN_COLUMN, val),
            FromSqlError::InvalidBlobSize { .. } => {
                Self::FromSqlConversionFailure(UNKNOWN_COLUMN, Type::Blob, Box::new(err))
            }
            FromSqlError::Other(source) => {
                Self::FromSqlConversionFailure(UNKNOWN_COLUMN, Type::Null, source)
            }
            _ => Self::FromSqlConversionFailure(UNKNOWN_COLUMN, Type::Null, Box::new(err)),
        }
    }
}

#[cfg(feature = "loadable_extension")]
impl From<ffi::InitError> for Error {
    #[cold]
    fn from(err: ffi::InitError) -> Self {
        Self::InitError(err)
    }
}

#[cfg(feature = "serde_json")]
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::ToSqlConversionFailure(value.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::SqliteFailure(ref err, None) => err.fmt(f),
            Self::SqliteFailure(_, Some(ref s)) => write!(f, "{s}"),
            Self::SqliteSingleThreadedMode => write!(
                f,
                "SQLite was compiled or configured for single-threaded use only"
            ),
            Self::FromSqlConversionFailure(i, ref t, ref err) => {
                if i == UNKNOWN_COLUMN {
                    err.fmt(f)
                } else {
                    write!(f, "Conversion error from type {t} at index: {i}, {err}")
                }
            }
            Self::IntegralValueOutOfRange(col, val) => {
                if col == UNKNOWN_COLUMN {
                    write!(f, "Integer {val} out of range")
                } else {
                    write!(f, "Integer {val} out of range at index {col}")
                }
            }
            Self::Utf8Error(col, ref err) => {
                if col == UNKNOWN_COLUMN {
                    err.fmt(f)
                } else {
                    write!(f, "{err} at index {col}")
                }
            }
            Self::NulError(ref err) => err.fmt(f),
            Self::InvalidParameterName(ref name) => write!(f, "Invalid parameter name: {name}"),
            Self::InvalidPath(ref p) => write!(f, "Invalid path: {}", p.to_string_lossy()),
            Self::ExecuteReturnedResults => {
                write!(f, "Execute returned results - did you mean to call query?")
            }
            Self::QueryReturnedNoRows => write!(f, "Query returned no rows"),
            Self::QueryReturnedMoreThanOneRow => write!(f, "Query returned more than one row"),
            Self::InvalidColumnIndex(i) => write!(f, "Invalid column index: {i}"),
            Self::InvalidColumnName(ref name) => write!(f, "Invalid column name: {name}"),
            Self::InvalidColumnType(i, ref name, ref t) => {
                write!(f, "Invalid column type {t} at index: {i}, name: {name}")
            }
            Self::InvalidParameterCount(i1, n1) => write!(
                f,
                "Wrong number of parameters passed to query. Got {i1}, needed {n1}"
            ),
            Self::StatementChangedRows(i) => write!(f, "Query changed {i} rows"),

            #[cfg(any(feature = "functions", feature = "vtab"))]
            Self::InvalidParameterType(i, ref t) => {
                write!(
                    f,
                    "Invalid function or filter parameter type {t} at index {i}"
                )
            }
            #[cfg(feature = "functions")]
            Self::UserFunctionError(ref err) => err.fmt(f),
            Self::ToSqlConversionFailure(ref err) => err.fmt(f),
            Self::Empty => write!(f, "SQL is empty or comment only"),
            Self::InvalidQuery => write!(f, "Query is not read-only"),
            #[cfg(feature = "vtab")]
            Self::ModuleError(ref desc) => write!(f, "{desc}"),
            Self::UnwindingPanic => write!(f, "unwinding panic"),
            #[cfg(feature = "functions")]
            Self::GetAuxWrongType => write!(f, "get_aux called with wrong type"),
            Self::MultipleStatement => write!(f, "Multiple statements provided"),
            #[cfg(feature = "blob")]
            Self::BlobSizeError => "Blob size is insufficient".fmt(f),
            Self::SqlInputError {
                ref msg,
                offset,
                ref sql,
                ..
            } => write!(f, "{msg} in {sql} at offset {offset}"),
            #[cfg(feature = "loadable_extension")]
            Self::InitError(ref err) => err.fmt(f),
            Self::InvalidDatabaseIndex(i) => write!(f, "Invalid database index: {i}"),
            #[cfg(feature = "pointer")]
            Self::PointerMustBePassedByValue => write!(f, "Pointer must be passed by value"),
            Self::PointerWrongType => write!(f, "get_clientdata called with wrong type"),
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match *self {
            Self::SqliteFailure(ref err, _) => Some(err),
            Self::Utf8Error(_, ref err) => Some(err),
            Self::NulError(ref err) => Some(err),

            Self::IntegralValueOutOfRange(..)
            | Self::SqliteSingleThreadedMode
            | Self::InvalidParameterName(_)
            | Self::ExecuteReturnedResults
            | Self::QueryReturnedNoRows
            | Self::QueryReturnedMoreThanOneRow
            | Self::InvalidColumnIndex(_)
            | Self::InvalidColumnName(_)
            | Self::InvalidColumnType(..)
            | Self::InvalidPath(_)
            | Self::InvalidParameterCount(..)
            | Self::StatementChangedRows(_)
            | Self::Empty
            | Self::InvalidQuery
            | Self::MultipleStatement => None,

            #[cfg(any(feature = "functions", feature = "vtab"))]
            Self::InvalidParameterType(..) => None,

            #[cfg(feature = "functions")]
            Self::UserFunctionError(ref err) => Some(&**err),

            Self::FromSqlConversionFailure(_, _, ref err)
            | Self::ToSqlConversionFailure(ref err) => Some(&**err),

            #[cfg(feature = "vtab")]
            Self::ModuleError(_) => None,

            Self::UnwindingPanic => None,

            #[cfg(feature = "functions")]
            Self::GetAuxWrongType => None,

            #[cfg(feature = "blob")]
            Self::BlobSizeError => None,
            Self::SqlInputError { ref error, .. } => Some(error),
            #[cfg(feature = "loadable_extension")]
            Self::InitError(ref err) => Some(err),
            Self::InvalidDatabaseIndex(_) => None,
            #[cfg(feature = "pointer")]
            Self::PointerMustBePassedByValue => None,
            Self::PointerWrongType => None,
        }
    }
}

impl Error {
    /// Returns the underlying SQLite error if this is [`Error::SqliteFailure`].
    #[inline]
    #[must_use]
    pub fn sqlite_error(&self) -> Option<&ffi::Error> {
        match self {
            Self::SqliteFailure(error, _) => Some(error),
            _ => None,
        }
    }

    /// Returns the underlying SQLite error code if this is
    /// [`Error::SqliteFailure`].
    #[inline]
    #[must_use]
    pub fn sqlite_error_code(&self) -> Option<ffi::ErrorCode> {
        self.sqlite_error().map(|error| error.code)
    }

    /// Returns the underlying SQLite extended error code if this is
    /// [`Error::SqliteFailure`].
    #[inline]
    #[must_use]
    pub fn sqlite_extended_error_code(&self) -> Option<c_int> {
        self.sqlite_error().map(|error| error.extended_code.into())
    }
}

// These are public but not re-exported by lib.rs, so only visible within crate.

#[cold]
pub fn error_from_sqlite_code(code: c_int, message: Option<String>) -> Error {
    Error::SqliteFailure(ffi::Error::new(code), message)
}

macro_rules! err {
    ($code:expr $(,)?) => {
        $crate::error::error_from_sqlite_code($code, None)
    };
    ($code:expr, $msg:literal $(,)?) => {
        $crate::error::error_from_sqlite_code($code, Some(format!($msg)))
    };
    ($code:expr, $err:expr $(,)?) => {
        $crate::error::error_from_sqlite_code($code, Some(format!($err)))
    };
    ($code:expr, $fmt:expr, $($arg:tt)*) => {
        $crate::error::error_from_sqlite_code($code, Some(format!($fmt, $($arg)*)))
    };
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        value
            .downcast()
            .unwrap_or_else(|e| err!(ffi::SQLITE_IOERR, "{}", e))
    }
}

#[cold]
pub unsafe fn error_from_handle(db: *mut ffi::sqlite3, code: c_int) -> Error {
    error_from_sqlite_code(code, unsafe { error_msg(db, code) })
}

unsafe fn error_msg(db: *mut ffi::sqlite3, code: c_int) -> Option<String> {
    unsafe {
        if db.is_null() || ffi::sqlite3_errcode(db) != code {
            let err_str = ffi::sqlite3_errstr(code);
            errmsg_to_string(err_str)
        } else {
            errmsg_to_string(ffi::sqlite3_errmsg(db))
        }
    }
}

pub unsafe fn decode_result_raw(db: *mut ffi::sqlite3, code: c_int) -> Result<()> {
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(unsafe { error_from_handle(db, code) })
    }
}

#[cold]
#[allow(unused_variables)]
pub unsafe fn error_with_offset(db: *mut ffi::sqlite3, code: c_int, sql: &[u8]) -> Error {
    unsafe {
        if db.is_null() {
            error_from_sqlite_code(code, None)
        } else {
            let error = ffi::Error::new(code);
            let msg = error_msg(db, code);
            if ffi::ErrorCode::Unknown == error.code {
                let offset = ffi::sqlite3_error_offset(db);
                if offset >= 0 {
                    return Error::SqlInputError {
                        error,
                        msg: msg.unwrap_or("error".to_owned()),
                        sql: String::from_utf8_lossy(sql).into_owned(),
                        offset,
                    };
                }
            }
            Error::SqliteFailure(error, msg)
        }
    }
}

pub fn check(code: c_int) -> Result<()> {
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(error_from_sqlite_code(code, None))
    }
}

/// Transform Rust error to SQLite error (message and code).
/// # Safety
/// This function is unsafe because it uses raw pointer
pub unsafe fn to_sqlite_error(
    db: *mut ffi::sqlite3,
    e: &Error,
    err_msg: *mut *mut c_char,
) -> c_int {
    use crate::util::alloc;

    match e {
        Error::SqliteFailure(err, s) => {
            if let Some(s) = s {
                unsafe { *err_msg = alloc(db, s).unwrap_or_default() };
            }
            err.extended_code.into()
        }
        err => {
            unsafe { *err_msg = alloc(db, err).unwrap_or_default() };
            ffi::SQLITE_ERROR
        }
    }
}

/// Set error code and message
/// # Safety
/// This function is unsafe because it uses raw pointer
#[cfg(feature = "modern_sqlite")] // 3.51.0
pub unsafe fn set_errmsg(
    db: *mut ffi::sqlite3,
    code: c_int,
    msg: Option<&std::ffi::CStr>,
) -> Result<()> {
    unsafe {
        decode_result_raw(
            db,
            ffi::sqlite3_set_errmsg(
                db,
                code,
                msg.map_or(std::ptr::null(), std::ffi::CStr::as_ptr),
            ),
        )
    }
}

/// To raise an error, use this method to set the
/// error message and return the error code.
#[cfg(any(feature = "functions", feature = "vtab"))]
pub unsafe fn result_error<T>(
    ctx: *mut ffi::sqlite3_context,
    result: Result<T>,
    default_code: c_int,
) -> c_int {
    unsafe {
        match result {
            Ok(_) => ffi::SQLITE_OK,
            Err(Error::SqliteFailure(err, s)) => {
                match err.extended_code.into() {
                    ffi::SQLITE_TOOBIG => {
                        ffi::sqlite3_result_error_toobig(ctx);
                    }
                    ffi::SQLITE_NOMEM => {
                        ffi::sqlite3_result_error_nomem(ctx);
                    }
                    code => {
                        if let Some(s) = s {
                            // sqlite3_result_error() resets the error code to
                            // SQLITE_ERROR.
                            ffi::sqlite3_result_error(
                                ctx,
                                s.as_ptr().cast::<c_char>(),
                                s.len().try_into().unwrap(),
                            );
                        }
                        ffi::sqlite3_result_error_code(ctx, code);
                    }
                }
                err.extended_code.into()
            }
            Err(err) => {
                let msg = err.to_string();
                // sqlite3_result_error() resets the error code to SQLITE_ERROR.
                ffi::sqlite3_result_error(
                    ctx,
                    msg.as_ptr().cast::<c_char>(),
                    msg.len().try_into().unwrap(),
                );
                ffi::sqlite3_result_error_code(ctx, default_code);
                default_code
            }
        }
    }
}

#[cfg(test)]
#[track_caller]
pub fn assert_fk_error(r: Result<()>) {
    std::assert_matches!(
        r,
        Err(Error::SqliteFailure(
            ffi::Error {
                code: crate::ErrorCode::ConstraintViolation,
                extended_code,
            },
            Some(msg),
        )) if msg == "FOREIGN KEY constraint failed" && extended_code == ffi::SQLITE_CONSTRAINT_FOREIGNKEY.try_into().unwrap()
    );
}
