//! Commit, Data Change and Rollback Notification Callbacks
#![expect(non_camel_case_types)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::catch_unwind;

#[cfg(feature = "preupdate_hook")]
pub use preupdate_hook::*;

use crate::util::cstr_from_ptr;
use crate::wal::CheckpointMode;
use crate::{Connection, InnerConnection, Result, ffi};

#[cfg(feature = "preupdate_hook")]
mod preupdate_hook;

/// Action Codes
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
#[non_exhaustive]
pub enum Action {
    /// Unsupported / unexpected action
    UNKNOWN = -1,
    /// DELETE command
    SQLITE_DELETE = ffi::SQLITE_DELETE,
    /// INSERT command
    SQLITE_INSERT = ffi::SQLITE_INSERT,
    /// UPDATE command
    SQLITE_UPDATE = ffi::SQLITE_UPDATE,
}

impl From<i32> for Action {
    #[inline]
    fn from(code: i32) -> Self {
        match code {
            ffi::SQLITE_DELETE => Self::SQLITE_DELETE,
            ffi::SQLITE_INSERT => Self::SQLITE_INSERT,
            ffi::SQLITE_UPDATE => Self::SQLITE_UPDATE,
            _ => Self::UNKNOWN,
        }
    }
}

/// The context received by an authorizer hook.
///
/// See <https://sqlite.org/c3ref/set_authorizer.html> for more info.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthContext<'c> {
    /// The action to be authorized.
    pub action: AuthAction<'c>,

    /// The database name, if applicable.
    pub database_name: Option<&'c str>,

    /// The inner-most trigger or view responsible for the access attempt.
    /// `None` if the access attempt was made by top-level SQL code.
    pub accessor: Option<&'c str>,
}

/// Actions and arguments found within a statement during
/// preparation.
///
/// See <https://sqlite.org/c3ref/c_alter_table.html> for more info.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum AuthAction<'c> {
    /// This variant is not normally produced by SQLite. You may encounter it
    // if you're using a different version than what's supported by this library.
    Unknown {
        /// The unknown authorization action code.
        code: i32,
        /// The third arg to the authorizer callback.
        arg1: Option<&'c str>,
        /// The fourth arg to the authorizer callback.
        arg2: Option<&'c str>,
    },
    CreateIndex {
        index_name: &'c str,
        table_name: &'c str,
    },
    CreateTable {
        table_name: &'c str,
    },
    CreateTempIndex {
        index_name: &'c str,
        table_name: &'c str,
    },
    CreateTempTable {
        table_name: &'c str,
    },
    CreateTempTrigger {
        trigger_name: &'c str,
        table_name: &'c str,
    },
    CreateTempView {
        view_name: &'c str,
    },
    CreateTrigger {
        trigger_name: &'c str,
        table_name: &'c str,
    },
    CreateView {
        view_name: &'c str,
    },
    Delete {
        table_name: &'c str,
    },
    DropIndex {
        index_name: &'c str,
        table_name: &'c str,
    },
    DropTable {
        table_name: &'c str,
    },
    DropTempIndex {
        index_name: &'c str,
        table_name: &'c str,
    },
    DropTempTable {
        table_name: &'c str,
    },
    DropTempTrigger {
        trigger_name: &'c str,
        table_name: &'c str,
    },
    DropTempView {
        view_name: &'c str,
    },
    DropTrigger {
        trigger_name: &'c str,
        table_name: &'c str,
    },
    DropView {
        view_name: &'c str,
    },
    Insert {
        table_name: &'c str,
    },
    Pragma {
        pragma_name: &'c str,
        /// The pragma value, if present (e.g., `PRAGMA name = value;`).
        pragma_value: Option<&'c str>,
    },
    Read {
        table_name: &'c str,
        column_name: &'c str,
    },
    Select,
    Transaction {
        operation: TransactionOperation,
    },
    Update {
        table_name: &'c str,
        column_name: &'c str,
    },
    Attach {
        filename: Option<&'c str>,
    },
    Detach {
        database_name: Option<&'c str>,
    },
    AlterTable {
        database_name: &'c str,
        table_name: &'c str,
    },
    Reindex {
        index_name: &'c str,
    },
    Analyze {
        table_name: &'c str,
    },
    CreateVtable {
        table_name: &'c str,
        module_name: &'c str,
    },
    DropVtable {
        table_name: &'c str,
        module_name: &'c str,
    },
    Function {
        function_name: &'c str,
    },
    Savepoint {
        operation: TransactionOperation,
        savepoint_name: &'c str,
    },
    Recursive,
}

impl<'c> AuthAction<'c> {
    fn from_raw(code: i32, arg1: Option<&'c str>, arg2: Option<&'c str>) -> Self {
        match (code, arg1, arg2) {
            (ffi::SQLITE_CREATE_INDEX, Some(index_name), Some(table_name)) => Self::CreateIndex {
                index_name,
                table_name,
            },
            (ffi::SQLITE_CREATE_TABLE, Some(table_name), _) => Self::CreateTable { table_name },
            (ffi::SQLITE_CREATE_TEMP_INDEX, Some(index_name), Some(table_name)) => {
                Self::CreateTempIndex {
                    index_name,
                    table_name,
                }
            }
            (ffi::SQLITE_CREATE_TEMP_TABLE, Some(table_name), _) => {
                Self::CreateTempTable { table_name }
            }
            (ffi::SQLITE_CREATE_TEMP_TRIGGER, Some(trigger_name), Some(table_name)) => {
                Self::CreateTempTrigger {
                    trigger_name,
                    table_name,
                }
            }
            (ffi::SQLITE_CREATE_TEMP_VIEW, Some(view_name), _) => {
                Self::CreateTempView { view_name }
            }
            (ffi::SQLITE_CREATE_TRIGGER, Some(trigger_name), Some(table_name)) => {
                Self::CreateTrigger {
                    trigger_name,
                    table_name,
                }
            }
            (ffi::SQLITE_CREATE_VIEW, Some(view_name), _) => Self::CreateView { view_name },
            (ffi::SQLITE_DELETE, Some(table_name), None) => Self::Delete { table_name },
            (ffi::SQLITE_DROP_INDEX, Some(index_name), Some(table_name)) => Self::DropIndex {
                index_name,
                table_name,
            },
            (ffi::SQLITE_DROP_TABLE, Some(table_name), _) => Self::DropTable { table_name },
            (ffi::SQLITE_DROP_TEMP_INDEX, Some(index_name), Some(table_name)) => {
                Self::DropTempIndex {
                    index_name,
                    table_name,
                }
            }
            (ffi::SQLITE_DROP_TEMP_TABLE, Some(table_name), _) => {
                Self::DropTempTable { table_name }
            }
            (ffi::SQLITE_DROP_TEMP_TRIGGER, Some(trigger_name), Some(table_name)) => {
                Self::DropTempTrigger {
                    trigger_name,
                    table_name,
                }
            }
            (ffi::SQLITE_DROP_TEMP_VIEW, Some(view_name), _) => Self::DropTempView { view_name },
            (ffi::SQLITE_DROP_TRIGGER, Some(trigger_name), Some(table_name)) => Self::DropTrigger {
                trigger_name,
                table_name,
            },
            (ffi::SQLITE_DROP_VIEW, Some(view_name), _) => Self::DropView { view_name },
            (ffi::SQLITE_INSERT, Some(table_name), _) => Self::Insert { table_name },
            (ffi::SQLITE_PRAGMA, Some(pragma_name), pragma_value) => Self::Pragma {
                pragma_name,
                pragma_value,
            },
            (ffi::SQLITE_READ, Some(table_name), Some(column_name)) => Self::Read {
                table_name,
                column_name,
            },
            (ffi::SQLITE_SELECT, ..) => Self::Select,
            (ffi::SQLITE_TRANSACTION, Some(operation_str), _) => Self::Transaction {
                operation: TransactionOperation::from_str(operation_str),
            },
            (ffi::SQLITE_UPDATE, Some(table_name), Some(column_name)) => Self::Update {
                table_name,
                column_name,
            },
            (ffi::SQLITE_ATTACH, filename, _) => Self::Attach { filename },
            (ffi::SQLITE_DETACH, database_name, _) => Self::Detach { database_name },
            (ffi::SQLITE_ALTER_TABLE, Some(database_name), Some(table_name)) => Self::AlterTable {
                database_name,
                table_name,
            },
            (ffi::SQLITE_REINDEX, Some(index_name), _) => Self::Reindex { index_name },
            (ffi::SQLITE_ANALYZE, Some(table_name), _) => Self::Analyze { table_name },
            (ffi::SQLITE_CREATE_VTABLE, Some(table_name), Some(module_name)) => {
                Self::CreateVtable {
                    table_name,
                    module_name,
                }
            }
            (ffi::SQLITE_DROP_VTABLE, Some(table_name), Some(module_name)) => Self::DropVtable {
                table_name,
                module_name,
            },
            (ffi::SQLITE_FUNCTION, _, Some(function_name)) => Self::Function { function_name },
            (ffi::SQLITE_SAVEPOINT, Some(operation_str), Some(savepoint_name)) => Self::Savepoint {
                operation: TransactionOperation::from_str(operation_str),
                savepoint_name,
            },
            (ffi::SQLITE_RECURSIVE, ..) => Self::Recursive,
            (code, arg1, arg2) => Self::Unknown { code, arg1, arg2 },
        }
    }
}

/// A transaction operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum TransactionOperation {
    Unknown,
    Begin,
    Release,
    Rollback,
}

impl TransactionOperation {
    fn from_str(op_str: &str) -> Self {
        match op_str {
            "BEGIN" => Self::Begin,
            "RELEASE" => Self::Release,
            "ROLLBACK" => Self::Rollback,
            _ => Self::Unknown,
        }
    }
}

/// [`authorizer`](Connection::authorizer) return code
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Authorization {
    /// Authorize the action.
    Allow,
    /// Don't allow access, but don't trigger an error either.
    Ignore,
    /// Trigger an error.
    Deny,
}

impl Authorization {
    fn into_raw(self) -> c_int {
        match self {
            Self::Allow => ffi::SQLITE_OK,
            Self::Ignore => ffi::SQLITE_IGNORE,
            Self::Deny => ffi::SQLITE_DENY,
        }
    }
}

impl Connection {
    /// Register a callback function to be invoked whenever a transaction is
    /// committed.
    ///
    /// The callback returns `true` to rollback.
    ///
    /// # Safety
    ///
    /// The callback implementation must not do anything that will modify the
    /// database connection that invoked the callback.
    #[inline]
    pub unsafe fn commit_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut() -> bool + Send + 'static,
    {
        self.db.borrow_mut().commit_hook(hook)
    }

    /// Register a callback function to be invoked whenever a transaction is
    /// rolled back.
    ///
    /// # Safety
    ///
    /// The callback implementation must not do anything that will modify the
    /// database connection that invoked the callback.
    #[inline]
    pub unsafe fn rollback_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut() + Send + 'static,
    {
        self.db.borrow_mut().rollback_hook(hook)
    }

    /// Register a callback function to be invoked whenever
    /// a row is updated, inserted or deleted in a rowid table.
    ///
    /// The callback parameters are:
    ///
    /// - the type of database update (`SQLITE_INSERT`, `SQLITE_UPDATE` or
    ///   `SQLITE_DELETE`),
    /// - the name of the database ("main", "temp", ...),
    /// - the name of the table that is updated,
    /// - the ROWID of the row that is updated.
    ///
    /// # Safety
    ///
    /// The update hook implementation must not do anything that will modify the
    /// database connection that invoked the update hook.
    #[inline]
    pub unsafe fn update_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut(Action, &str, &str, i64) + Send + 'static,
    {
        self.db.borrow_mut().update_hook(hook)
    }

    /// Register a callback that is invoked each time data is committed to a
    /// database in wal mode.
    ///
    /// A single database handle may have at most a single write-ahead log
    /// callback registered at one time. Calling `wal_hook` replaces any
    /// previously registered write-ahead log callback. Note that the
    /// `sqlite3_wal_autocheckpoint()` interface and the `wal_autocheckpoint`
    /// pragma both invoke `sqlite3_wal_hook()` and will overwrite any prior
    /// `sqlite3_wal_hook()` settings.
    ///
    /// # Safety
    ///
    /// The wal hook implementation must not do anything that will modify the
    /// database connection that invoked the wal hook except checkpoint the
    /// database.
    pub unsafe fn wal_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut(&mut Wal, c_int) -> Result<()> + Send + 'static,
    {
        unsafe extern "C" fn wal_hook_callback<F>(
            client_data: *mut c_void,
            db: *mut ffi::sqlite3,
            db_name: *const c_char,
            pages: c_int,
        ) -> c_int
        where
            F: FnMut(&mut Wal, c_int) -> Result<()>,
        {
            unsafe {
                catch_unwind(|| {
                    let hook_fn: *mut F = client_data.cast::<F>();
                    let mut wal = Wal {
                        db: InnerConnection::new(db, false),
                        db_name,
                    };
                    match (*hook_fn)(&mut wal, pages) {
                        Ok(()) => ffi::SQLITE_OK,
                        Err(e) => e
                            .sqlite_error()
                            .map_or(ffi::SQLITE_ERROR, |x| x.extended_code.into()),
                    }
                })
                .unwrap_or_default()
            }
        }
        let x = hook.as_ref().map(|_| wal_hook_callback::<F> as _);
        let mut c = self.db.borrow_mut();
        c.set_clientdata(c"sqlite3_wal_hook", x, hook, |db, x, bh| unsafe {
            if bh.is_null() {
                ffi::sqlite3_wal_hook(db, None, bh.cast());
            } else {
                ffi::sqlite3_wal_hook(db, x, bh.cast());
            }
            ffi::SQLITE_OK
        })?;
        Ok(())
    }

    /// Register a query progress callback.
    ///
    /// The parameter `num_ops` is the approximate number of virtual machine
    /// instructions that are evaluated between successive invocations of the
    /// `handler`. If `num_ops` is less than one then the progress handler
    /// is disabled.
    ///
    /// If the progress callback returns `true`, the operation is interrupted.
    ///
    /// # Safety
    ///
    /// The progress handler callback must not do anything that will modify the
    /// database connection that invoked the progress handler.
    pub unsafe fn progress_handler<F>(&mut self, num_ops: c_int, handler: Option<F>) -> Result<()>
    where
        F: FnMut() -> bool + Send + 'static,
    {
        self.db.borrow_mut().progress_handler(num_ops, handler)
    }

    /// Register an authorizer callback that's invoked
    /// as a statement is being prepared.
    ///
    /// # Safety
    ///
    /// The authorizer callback must not do anything that will modify the
    /// database connection that invoked the authorizer callback.
    #[inline]
    pub unsafe fn authorizer<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: for<'r> FnMut(AuthContext<'r>) -> Authorization + Send + 'static,
    {
        self.db.borrow_mut().authorizer(hook)
    }
}

/// Write-Ahead Log
pub struct Wal {
    db: InnerConnection,
    db_name: *const c_char,
}

impl Wal {
    /// Checkpoint a database
    pub fn checkpoint(&mut self) -> Result<()> {
        self.checkpoint_v2(CheckpointMode::default())?;
        Ok(())
    }

    /// Checkpoint a database
    pub fn checkpoint_v2(&mut self, mode: CheckpointMode) -> Result<(c_int, c_int)> {
        self.db
            .wal_checkpoint_v2(Some(unsafe { CStr::from_ptr(self.db_name) }), mode)
    }

    /// Name of the database that was written to
    #[must_use]
    pub fn name(&self) -> &CStr {
        unsafe { CStr::from_ptr(self.db_name) }
    }
}

impl InnerConnection {
    /// ```compile_fail
    /// use rusqlite::{Connection, Result};
    /// fn main() -> Result<()> {
    ///     let mut db = Connection::open_in_memory()?;
    ///     {
    ///         let mut called = std::sync::atomic::AtomicBool::new(false);
    ///         db.commit_hook(Some(|| {
    ///             called.store(true, std::sync::atomic::Ordering::Relaxed);
    ///             true
    ///         }));
    ///     }
    ///     assert!(db
    ///         .execute_batch(
    ///             "BEGIN;
    ///         CREATE TABLE foo (t TEXT);
    ///         COMMIT;",
    ///         )
    ///         .is_err());
    ///     Ok(())
    /// }
    /// ```
    fn commit_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut() -> bool + Send + 'static,
    {
        unsafe extern "C" fn call_boxed_closure<F>(p_arg: *mut c_void) -> c_int
        where
            F: FnMut() -> bool,
        {
            unsafe {
                let r = catch_unwind(|| {
                    let boxed_hook: *mut F = p_arg.cast::<F>();
                    (*boxed_hook)()
                });
                c_int::from(r.unwrap_or_default())
            }
        }
        let x = hook.as_ref().map(|_| call_boxed_closure::<F> as _);
        self.set_clientdata(c"sqlite3_commit_hook", x, hook, |db, x, bh| unsafe {
            if bh.is_null() {
                ffi::sqlite3_commit_hook(db, None, bh.cast());
            } else {
                ffi::sqlite3_commit_hook(db, x, bh.cast());
            }
            ffi::SQLITE_OK
        })?;
        Ok(())
    }

    /// ```compile_fail
    /// use rusqlite::{Connection, Result};
    /// fn main() -> Result<()> {
    ///     let mut db = Connection::open_in_memory()?;
    ///     {
    ///         let mut called = std::sync::atomic::AtomicBool::new(false);
    ///         db.rollback_hook(Some(|| {
    ///             called.store(true, std::sync::atomic::Ordering::Relaxed);
    ///         }));
    ///     }
    ///     assert!(db
    ///         .execute_batch(
    ///             "BEGIN;
    ///         CREATE TABLE foo (t TEXT);
    ///         ROLLBACK;",
    ///         )
    ///         .is_err());
    ///     Ok(())
    /// }
    /// ```
    fn rollback_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut() + Send + 'static,
    {
        unsafe extern "C" fn call_boxed_closure<F>(p_arg: *mut c_void)
        where
            F: FnMut(),
        {
            unsafe {
                drop(catch_unwind(|| {
                    let boxed_hook: *mut F = p_arg.cast::<F>();
                    (*boxed_hook)();
                }));
            }
        }

        let x = hook.as_ref().map(|_| call_boxed_closure::<F> as _);
        self.set_clientdata(c"sqlite3_rollback_hook", x, hook, |db, x, bh| unsafe {
            if bh.is_null() {
                ffi::sqlite3_rollback_hook(db, None, bh.cast());
            } else {
                ffi::sqlite3_rollback_hook(db, x, bh.cast());
            }
            ffi::SQLITE_OK
        })?;
        Ok(())
    }

    /// ```compile_fail
    /// use rusqlite::{Connection, Result};
    /// fn main() -> Result<()> {
    ///     let mut db = Connection::open_in_memory()?;
    ///     {
    ///         let mut called = std::sync::atomic::AtomicBool::new(false);
    ///         db.update_hook(Some(|_, _: &str, _: &str, _| {
    ///             called.store(true, std::sync::atomic::Ordering::Relaxed);
    ///         }));
    ///     }
    ///     db.execute_batch("CREATE TABLE foo AS SELECT 1 AS bar;")
    /// }
    /// ```
    fn update_hook<F>(&mut self, hook: Option<F>) -> Result<()>
    where
        F: FnMut(Action, &str, &str, i64) + Send + 'static,
    {
        unsafe extern "C" fn call_boxed_closure<F>(
            p_arg: *mut c_void,
            action_code: c_int,
            p_db_name: *const c_char,
            p_table_name: *const c_char,
            row_id: i64,
        ) where
            F: FnMut(Action, &str, &str, i64),
        {
            let action = Action::from(action_code);
            unsafe {
                drop(catch_unwind(|| {
                    let boxed_hook: *mut F = p_arg.cast::<F>();
                    (*boxed_hook)(
                        action,
                        expect_utf8(p_db_name, "database name"),
                        expect_utf8(p_table_name, "table name"),
                        row_id,
                    );
                }));
            }
        }

        let x = hook.as_ref().map(|_| call_boxed_closure::<F> as _);
        self.set_clientdata(c"sqlite3_update_hook", x, hook, |db, x, bh| unsafe {
            if bh.is_null() {
                ffi::sqlite3_update_hook(db, None, bh.cast());
            } else {
                ffi::sqlite3_update_hook(db, x, bh.cast());
            }
            ffi::SQLITE_OK
        })?;
        Ok(())
    }

    /// ```compile_fail
    /// use rusqlite::{Connection, Result};
    /// fn main() -> Result<()> {
    ///     let mut db = Connection::open_in_memory()?;
    ///     {
    ///         let mut called = std::sync::atomic::AtomicBool::new(false);
    ///         db.progress_handler(
    ///             1,
    ///             Some(|| {
    ///                 called.store(true, std::sync::atomic::Ordering::Relaxed);
    ///                 true
    ///             }),
    ///         );
    ///     }
    ///     assert!(db
    ///         .execute_batch("BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")
    ///         .is_err());
    ///     Ok(())
    /// }
    /// ```
    fn progress_handler<F>(&mut self, num_ops: c_int, handler: Option<F>) -> Result<()>
    where
        F: FnMut() -> bool + Send + 'static,
    {
        unsafe extern "C" fn call_boxed_closure<F>(p_arg: *mut c_void) -> c_int
        where
            F: FnMut() -> bool,
        {
            unsafe {
                let r = catch_unwind(|| {
                    let boxed_handler: *mut F = p_arg.cast::<F>();
                    (*boxed_handler)()
                });
                c_int::from(r.unwrap_or_default())
            }
        }

        let x = handler.as_ref().map(|_| call_boxed_closure::<F> as _);
        self.set_clientdata(
            c"sqlite3_progress_handler",
            (num_ops, x),
            handler,
            |db, (num_ops, x), bh| unsafe {
                if bh.is_null() {
                    ffi::sqlite3_progress_handler(db, num_ops, None, bh.cast());
                } else {
                    ffi::sqlite3_progress_handler(db, num_ops, x, bh.cast());
                }
                ffi::SQLITE_OK
            },
        )?;
        Ok(())
    }

    /// ```compile_fail
    /// use rusqlite::{Connection, Result};
    /// fn main() -> Result<()> {
    ///     let mut db = Connection::open_in_memory()?;
    ///     {
    ///         let mut called = std::sync::atomic::AtomicBool::new(false);
    ///         db.authorizer(Some(|_: rusqlite::hooks::AuthContext<'_>| {
    ///             called.store(true, std::sync::atomic::Ordering::Relaxed);
    ///             rusqlite::hooks::Authorization::Deny
    ///         }));
    ///     }
    ///     assert!(db
    ///         .execute_batch("BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")
    ///         .is_err());
    ///     Ok(())
    /// }
    /// ```
    fn authorizer<'c, F>(&'c mut self, authorizer: Option<F>) -> Result<()>
    where
        F: for<'r> FnMut(AuthContext<'r>) -> Authorization + Send + 'static,
    {
        unsafe extern "C" fn call_boxed_closure<'c, F>(
            p_arg: *mut c_void,
            action_code: c_int,
            param1: *const c_char,
            param2: *const c_char,
            db_name: *const c_char,
            trigger_or_view_name: *const c_char,
        ) -> c_int
        where
            F: FnMut(AuthContext<'c>) -> Authorization + Send + 'static,
        {
            unsafe {
                catch_unwind(|| {
                    let action = AuthAction::from_raw(
                        action_code,
                        expect_optional_utf8(param1, "authorizer param 1"),
                        expect_optional_utf8(param2, "authorizer param 2"),
                    );
                    let auth_ctx = AuthContext {
                        action,
                        database_name: expect_optional_utf8(db_name, "database name"),
                        accessor: expect_optional_utf8(
                            trigger_or_view_name,
                            "accessor (inner-most trigger or view)",
                        ),
                    };
                    let boxed_hook: *mut F = p_arg.cast::<F>();
                    (*boxed_hook)(auth_ctx)
                })
                .map_or(ffi::SQLITE_ERROR, Authorization::into_raw)
            }
        }

        let x = authorizer
            .as_ref()
            .map(|_| call_boxed_closure::<'c, F> as _);
        self.set_clientdata(
            c"sqlite3_set_authorizer",
            x,
            authorizer,
            |db, x, bh| unsafe {
                if bh.is_null() {
                    ffi::sqlite3_set_authorizer(db, None, bh.cast())
                } else {
                    ffi::sqlite3_set_authorizer(db, x, bh.cast())
                }
            },
        )?;
        Ok(())
    }
}

fn expect_utf8<'a>(p_str: *const c_char, description: &'static str) -> &'a str {
    expect_optional_utf8(p_str, description)
        .unwrap_or_else(|| panic!("received empty {description}"))
}

fn expect_optional_utf8<'a>(p_str: *const c_char, description: &'static str) -> Option<&'a str> {
    cstr_from_ptr(p_str).map(|s| {
        s.to_str()
            .unwrap_or_else(|_| panic!("received non-utf8 string as {description}"))
    })
}

#[cfg(all(test, not(miri)))]
mod test {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use super::{Action, Wal};
    use crate::{Connection, MAIN_DB, Result};

    #[test]
    fn test_commit_hook() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe {
            db.commit_hook(Some(|| {
                CALLED.store(true, Ordering::Relaxed);
                false
            }))?;
        }
        db.execute_batch(c"BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")?;
        assert!(CALLED.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn test_commit_hook_captured_value() -> Result<()> {
        static SEEN: AtomicU32 = AtomicU32::new(0);

        let mut db = Connection::open_in_memory()?;
        let captured = 42;
        unsafe {
            db.commit_hook(Some(move || {
                SEEN.store(captured, Ordering::Relaxed);
                false
            }))?;
        }
        db.execute_batch(c"CREATE TABLE foo (t TEXT);")?;
        assert_eq!(42, SEEN.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn test_fn_commit_hook() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        fn hook() -> bool {
            true
        }

        unsafe {
            db.commit_hook(Some(hook))?;
        }
        db.execute_batch(c"BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")
            .unwrap_err();
        Ok(())
    }

    #[test]
    fn test_rollback_hook() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe {
            db.rollback_hook(Some(|| {
                CALLED.store(true, Ordering::Relaxed);
            }))?;
        }
        db.execute_batch(c"BEGIN; CREATE TABLE foo (t TEXT); ROLLBACK;")?;
        assert!(CALLED.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn test_update_hook() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe {
            db.update_hook(Some(|action, db: &str, tbl: &str, row_id| {
                assert_eq!(Action::SQLITE_INSERT, action);
                assert_eq!("main", db);
                assert_eq!("foo", tbl);
                assert_eq!(1, row_id);
                CALLED.store(true, Ordering::Relaxed);
            }))?;
        }
        db.execute_batch(c"CREATE TABLE foo (t TEXT)")?;
        db.execute_batch(c"INSERT INTO foo VALUES ('lisa')")?;
        assert!(CALLED.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn test_progress_handler() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe {
            db.progress_handler(
                1,
                Some(|| {
                    CALLED.store(true, Ordering::Relaxed);
                    false
                }),
            )?;
        }
        db.execute_batch(c"BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")?;
        assert!(CALLED.load(Ordering::Relaxed));
        Ok(())
    }

    #[test]
    fn test_progress_handler_interrupt() -> Result<()> {
        let mut db = Connection::open_in_memory()?;

        fn handler() -> bool {
            true
        }

        unsafe {
            db.progress_handler(1, Some(handler))?;
        }
        db.execute_batch(c"BEGIN; CREATE TABLE foo (t TEXT); COMMIT;")
            .unwrap_err();
        Ok(())
    }

    #[test]
    fn test_authorizer() -> Result<()> {
        use super::{AuthAction, AuthContext, Authorization};

        let mut db = Connection::open_in_memory()?;
        db.execute_batch(c"CREATE TABLE foo (public TEXT, private TEXT)")?;

        let authorizer = move |ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                column_name: "private",
                ..
            } => Authorization::Ignore,
            AuthAction::DropTable { .. } => Authorization::Deny,
            AuthAction::Attach { filename: None } => Authorization::Deny,
            AuthAction::Detach {
                database_name: None,
            } => Authorization::Deny,
            AuthAction::Pragma { .. } => panic!("shouldn't be called"),
            _ => Authorization::Allow,
        };

        unsafe {
            db.authorizer(Some(authorizer))?;
        }
        db.execute_batch(
            c"BEGIN TRANSACTION; INSERT INTO foo VALUES ('pub txt', 'priv txt'); COMMIT;",
        )?;
        db.query_row_and_then(c"SELECT * FROM foo", [], |row| -> Result<()> {
            assert_eq!(row.get::<_, String>("public")?, "pub txt");
            assert!(row.get::<_, Option<String>>("private")?.is_none());
            Ok(())
        })?;
        db.execute_batch(c"DROP TABLE foo").unwrap_err();
        db.execute_batch(c"ATTACH ':mem'||'ory:' AS mem")
            .unwrap_err();
        db.execute_batch(c"ATTACH ':memory:' AS mem")?;
        db.execute_batch(c"DETACH 'me' || 'm'").unwrap_err();
        db.execute_batch(c"DETACH 'mem'")?;

        unsafe {
            db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
        }
        db.pragma_update(None, "user_version", 1)?; // Disallowed by first authorizer, but it's now removed.

        Ok(())
    }

    #[cfg_attr(
        all(target_family = "wasm", target_os = "unknown"),
        ignore = "no filesystem on this platform"
    )]
    #[test]
    fn wal_hook() -> Result<()> {
        let temp_dir = tempfile::tempdir()?;
        let path = temp_dir.path().join("wal-hook.db3");

        let mut db = Connection::open(&path)?;
        let journal_mode: String =
            db.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
        assert_eq!(journal_mode, "wal");

        static CALLED: AtomicBool = AtomicBool::new(false);
        unsafe {
            db.wal_hook(Some(|wal: &'_ mut Wal, pages| {
                assert_eq!(wal.name(), MAIN_DB);
                assert!(pages > 0);
                CALLED.swap(true, Ordering::Relaxed);
                wal.checkpoint()
            }))?;
        }
        db.execute_batch(c"CREATE TABLE x(c);")?;
        assert!(CALLED.load(Ordering::Relaxed));

        unsafe {
            db.wal_hook(Some(|wal: &'_ mut Wal, pages| {
                assert!(pages > 0);
                let (log, ckpt) = wal.checkpoint_v2(super::CheckpointMode::TRUNCATE)?;
                assert_eq!(log, 0);
                assert_eq!(ckpt, 0);
                Ok(())
            }))?;
        }
        db.execute_batch(c"CREATE TABLE y(c);")?;

        unsafe { db.wal_hook(None::<fn(&mut Wal, std::ffi::c_int) -> Result<()>>) }
    }

    #[test]
    fn test_non_owning_hooks_cleanup() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;

        static CALLED: AtomicBool = AtomicBool::new(false);
        CALLED.store(false, Ordering::Relaxed);
        unsafe {
            conn.commit_hook(Some(|| {
                CALLED.store(true, Ordering::Relaxed);
                false
            }))?;
        }

        let non_owning_conn = unsafe { Connection::from_handle(conn.handle()) }?;
        drop(non_owning_conn);

        conn.execute_batch(c"CREATE TABLE test(value)")?;
        assert!(CALLED.load(Ordering::Relaxed));
        Ok(())
    }
}
