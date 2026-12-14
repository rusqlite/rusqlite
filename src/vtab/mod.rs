//! Create virtual tables.
//!
//! Follow these steps to create your own virtual table:
//! 1. Write implementation of [`VTab`] and [`VTabCursor`] traits.
//! 2. Create an instance of the [`Module`] structure specialized for [`VTab`]
//!    impl. from step 1.
//! 3. Register your [`Module`] structure using [`Connection::create_module`].
//! 4. Run a `CREATE VIRTUAL TABLE` command that specifies the new module in the
//!    `USING` clause.
//!
//! (See [SQLite doc](http://sqlite.org/vtab.html))
//!
//! # Building a module
//!
//! Use [`Module::new()`] to create a base module, then chain `with_*` methods
//! to enable additional capabilities if needed. Each method is only available when your
//! virtual table type implements the corresponding trait.
//!
//! ```rust,ignore
//! use rusqlite::vtab::{Module, VTab, CreateVTab, VTabKind};
//!
//! // Eponymous-only read-only table (simplest case)
//! const SIMPLE: &Module<MyVTab> = &Module::new();
//!
//! // Read-only table with CREATE VIRTUAL TABLE support
//! const READ_ONLY: &Module<MyVTab> = &Module::new().with_create();
//!
//! // Writable table with transaction support
//! const WITH_TX: &Module<MyVTab> = &Module::new()
//!     .with_update()
//!     .with_transactions();
//!
//! // Table with rename support (for ALTER TABLE RENAME)
//! const RENAMEABLE: &Module<MyVTab> = &Module::new()
//!     .with_create()
//!     .with_rename();
//!
//! // Table with integrity checking (PRAGMA integrity_check support)
//! // Requires the `modern_sqlite` feature (SQLite >= 3.44.0)
//! #[cfg(feature = "modern_sqlite")]
//! const WITH_INTEGRITY: &Module<MyVTab> = &Module::new()
//!     .with_create()
//!     .with_integrity();
//! ```
//!
//! ## Available capabilities
//!
//! | Method | Trait Required | Description |
//! |--------|----------------|-------------|
//! | [`with_create()`](Module::with_create) | [`CreateVTab`] | Enable `CREATE VIRTUAL TABLE` support |
//! | [`with_update()`](Module::with_update) | [`UpdateVTab`] | Enable INSERT/UPDATE/DELETE |
//! | [`with_transactions()`](Module::with_transactions) | [`TransactionVTab`] | Enable transaction callbacks |
//! | [`with_savepoints()`](Module::with_savepoints) | [`SavepointVTab`] | Enable nested transactions |
//! | [`with_rename()`](Module::with_rename) | [`RenameVTab`] | Enable `ALTER TABLE RENAME` |
//! | [`with_find_function()`](Module::with_find_function) | [`FindFunctionVTab`] | Enable SQL function overloading |
//! | [`with_shadow_name()`](Module::with_shadow_name) | [`ShadowNameVTab`] | Identify shadow tables |
//! | [`with_integrity()`](Module::with_integrity) | [`IntegrityVTab`] | Enable `PRAGMA integrity_check` |
//!
//! ## Legacy module functions
//!
//! - [`Module::eponymous_only_module()`] - Eponymous-only read-only table
//! - [`Module::read_only_module()`] - Read-only table with CREATE support
//! - [`Module::update_module()`] - Writable table
//! - [`Module::update_module_with_tx()`] - Writable table with transactions
use std::borrow::Cow::{self, Borrowed, Owned};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::panic::{RefUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;
use std::str::Utf8Error;

use crate::ffi::{sqlite3_context, sqlite3_free, sqlite3_value};

use crate::error::{check, error_from_sqlite_code, to_sqlite_error};
use crate::ffi;
pub use crate::ffi::{sqlite3_vtab, sqlite3_vtab_cursor};
#[cfg(feature = "functions")]
use crate::functions::call_boxed_closure;
use crate::types::{Assign, RawValue, ToSql, ValueRef};
pub use crate::types::{ValueIter, Values};
use crate::util::{alloc, cstr_from_ptr, free_boxed_value, from_raw_parts, from_raw_parts_mut};
use crate::{Connection, Error, InnerConnection, Name, Result};

// let conn: Connection = ...;
// let mod: Module = ...; // VTab builder
// conn.create_module("module", mod);
//
// conn.execute("CREATE VIRTUAL TABLE foo USING module(...)");
// \-> Module::xcreate
//  |-> let vtab: VTab = ...; // on the heap
//  \-> conn.declare_vtab("CREATE TABLE foo (...)");
// conn = Connection::open(...);
// \-> Module::xconnect
//  |-> let vtab: VTab = ...; // on the heap
//  \-> conn.declare_vtab("CREATE TABLE foo (...)");
//
// conn.close();
// \-> vtab.xdisconnect
// conn.execute("DROP TABLE foo");
// \-> vtab.xDestroy
//
// let stmt = conn.prepare("SELECT ... FROM foo WHERE ...");
// \-> vtab.xbestindex
// stmt.query().next();
// \-> vtab.xopen
//  |-> let cursor: VTabCursor = ...; // on the heap
//  |-> cursor.xfilter or xnext
//  |-> cursor.xeof
//  \-> if not eof { cursor.column or xrowid } else { cursor.xclose }
//

// db: *mut ffi::sqlite3 => VTabConnection
// module: *const ffi::sqlite3_module => Module
// aux: *mut c_void => Module::Aux
// ffi::sqlite3_vtab => VTab
// ffi::sqlite3_vtab_cursor => VTabCursor

/// Virtual table kind
pub enum VTabKind {
    /// Non-eponymous
    Default,
    /// [`create`](CreateVTab::create) == [`connect`](VTab::connect)
    ///
    /// See [SQLite doc](https://sqlite.org/vtab.html#eponymous_virtual_tables)
    Eponymous,
    /// No [`create`](CreateVTab::create) / [`destroy`](CreateVTab::destroy) or
    /// not used
    ///
    /// SQLite >= 3.9.0
    ///
    /// See [SQLite doc](https://sqlite.org/vtab.html#eponymous_only_virtual_tables)
    EponymousOnly,
}

/// Virtual table module
///
/// (See [SQLite doc](https://sqlite.org/c3ref/module.html))
#[repr(transparent)]
pub struct Module<T: VTab> {
    base: ffi::sqlite3_module,
    phantom: PhantomData<T>,
}

union ModuleZeroHack {
    bytes: [u8; size_of::<ffi::sqlite3_module>()],
    module: ffi::sqlite3_module,
}

// Used as a trailing initializer for sqlite3_module -- this way we avoid having
// the build fail if buildtime_bindgen is on. This is safe, as bindgen-generated
// structs are allowed to be zeroed.
const ZERO_MODULE: ffi::sqlite3_module = unsafe {
    ModuleZeroHack {
        bytes: [0_u8; size_of::<ffi::sqlite3_module>()],
    }
    .module
};

impl<T: VTab> Module<T> {
    /// Create an eponymous only virtual table implementation.
    ///
    /// Step 2 of [Creating New Virtual Table Implementations](https://sqlite.org/vtab.html#creating_new_virtual_table_implementations).
    #[must_use]
    pub const fn eponymous_only_module() -> Self {
        //  For eponymous-only virtual tables, the xCreate method is NULL
        Module {
            base: ffi::sqlite3_module {
                // We don't use methods provided by versions > 1
                iVersion: 1,
                xCreate: None,
                xConnect: Some(rust_connect::<T>),
                xBestIndex: Some(rust_best_index::<T>),
                xDisconnect: Some(rust_disconnect::<T>),
                xDestroy: None,
                xOpen: Some(rust_open::<T>),
                xClose: Some(rust_close::<T::Cursor<'_>>),
                xFilter: Some(rust_filter::<T::Cursor<'_>>),
                xNext: Some(rust_next::<T::Cursor<'_>>),
                xEof: Some(rust_eof::<T::Cursor<'_>>),
                xColumn: Some(rust_column::<T::Cursor<'_>>),
                xRowid: if T::WITHOUT_ROWID {
                    None
                } else {
                    Some(rust_rowid::<T::Cursor<'_>>)
                },
                xUpdate: None,
                xBegin: None,
                xSync: None,
                xCommit: None,
                xRollback: None,
                xFindFunction: None,
                xRename: None,
                ..ZERO_MODULE
            },
            phantom: PhantomData::<T>,
        }
    }

    /// Create a module with only the mandatory callbacks.
    #[must_use]
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self::eponymous_only_module()
    }

    /// Create a read-only virtual table implementation.
    ///
    /// Step 2 of [Creating New Virtual Table Implementations](https://sqlite.org/vtab.html#creating_new_virtual_table_implementations).
    #[must_use]
    pub const fn read_only_module() -> Self
    where
        T: CreateVTab,
    {
        Self::eponymous_only_module().with_create()
    }

    /// Enable CreateVTab callbacks.
    #[must_use]
    pub const fn with_create(self) -> Self
    where
        T: CreateVTab,
    {
        let mut module = self;
        match T::KIND {
            VTabKind::EponymousOnly => module,
            VTabKind::Eponymous => {
                // A virtual table is eponymous if its xCreate method is the exact same function
                // as the xConnect method
                module.base.xCreate = module.base.xConnect;
                module.base.xDestroy = module.base.xDisconnect;
                module
            }
            _ => {
                // The xConnect and xCreate methods may do the same thing, but they must be
                // different so that the virtual table is not an eponymous virtual table.
                module.base.xCreate = Some(rust_create::<T>);
                module.base.xDestroy = Some(rust_destroy::<T>);
                module
            }
        }
    }

    /// Create a modifiable virtual table implementation.
    ///
    /// Step 2 of [Creating New Virtual Table Implementations](https://sqlite.org/vtab.html#creating_new_virtual_table_implementations).
    #[must_use]
    pub const fn update_module() -> Self
    where
        T: UpdateVTab,
    {
        Self::read_only_module().with_update()
    }

    /// Enable UpdateVTab callbacks.
    #[must_use]
    pub const fn with_update(self) -> Self
    where
        T: UpdateVTab,
    {
        let mut module = self.with_create();
        module.base.xUpdate = Some(rust_update::<T>);
        module
    }

    /// Create a modifiable virtual table implementation with support for transactions.
    ///
    /// Step 2 of [Creating New Virtual Table Implementations](https://sqlite.org/vtab.html#creating_new_virtual_table_implementations).
    #[must_use]
    pub const fn update_module_with_tx() -> Self
    where
        T: TransactionVTab,
    {
        Self::update_module().with_transactions()
    }

    /// Enable TransactionVTab callbacks.
    #[must_use]
    pub const fn with_transactions(self) -> Self
    where
        T: TransactionVTab,
    {
        let mut module = self;
        module.base.xBegin = Some(rust_begin::<T>);
        module.base.xSync = Some(rust_sync::<T>);
        module.base.xCommit = Some(rust_commit::<T>);
        module.base.xRollback = Some(rust_rollback::<T>);
        module
    }

    /// Enable ShadowNameVTab callbacks.
    #[must_use]
    pub const fn with_shadow_name(mut self) -> Self
    where
        T: ShadowNameVTab,
    {
        if self.base.iVersion < 3 {
            self.base.iVersion = 3;
        }
        self.base.xShadowName = Some(rust_shadow_name::<T>);
        self
    }

    /// Enable IntegrityVTab callbacks.
    #[cfg(feature = "modern_sqlite")]
    #[must_use]
    pub const fn with_integrity(mut self) -> Self
    where
        T: IntegrityVTab,
    {
        if self.base.iVersion < 4 {
            self.base.iVersion = 4;
        }
        self.base.xIntegrity = Some(rust_integrity::<T>);
        self
    }

    /// Enable SavepointVTab callbacks.
    #[must_use]
    pub const fn with_savepoints(mut self) -> Self
    where
        T: SavepointVTab,
    {
        if self.base.iVersion < 2 {
            self.base.iVersion = 2;
        }
        self.base.xSavepoint = Some(rust_savepoint::<T>);
        self.base.xRelease = Some(rust_release_savepoint::<T>);
        self.base.xRollbackTo = Some(rust_rollback_to::<T>);
        self
    }

    /// Enable FindFunctionVTab callbacks.
    #[must_use]
    pub const fn with_find_function(mut self) -> Self
    where
        T: FindFunctionVTab,
    {
        self.base.xFindFunction = Some(rust_find_function::<T>);
        self
    }

    /// Enable xRename.
    #[must_use]
    pub const fn with_rename(mut self) -> Self
    where
        T: RenameVTab,
    {
        self.base.xRename = Some(rust_rename::<T>);
        self
    }

    /// No `xRowid`
    #[must_use]
    pub const fn without_rowid(mut self) -> Self {
        self.base.xRowid = None;
        self
    }

    /// No `xSync`
    #[must_use]
    pub const fn without_sync(mut self) -> Self
    where
        T: TransactionVTab,
    {
        self.base.xSync = None;
        self
    }
}

/// Virtual table configuration options
#[repr(i32)]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum VTabConfig {
    /// Equivalent to `SQLITE_VTAB_CONSTRAINT_SUPPORT`
    ConstraintSupport = ffi::SQLITE_VTAB_CONSTRAINT_SUPPORT,
    /// Equivalent to `SQLITE_VTAB_INNOCUOUS`
    Innocuous = ffi::SQLITE_VTAB_INNOCUOUS,
    /// Equivalent to `SQLITE_VTAB_DIRECTONLY`
    DirectOnly = ffi::SQLITE_VTAB_DIRECTONLY,
    /// Equivalent to `SQLITE_VTAB_USES_ALL_SCHEMAS`
    UsesAllSchemas = ffi::SQLITE_VTAB_USES_ALL_SCHEMAS,
}

/// `feature = "vtab"`
pub struct VTabConnection(*mut ffi::sqlite3);

impl VTabConnection {
    /// Configure various facets of the virtual table interface
    pub fn config(&mut self, config: VTabConfig) -> Result<()> {
        check(unsafe { ffi::sqlite3_vtab_config(self.0, config as c_int) })
    }

    /// Create a global stub function for vtab function overloading ([`FindFunctionVTab`]).
    /// The stub will always throw an error if used directly.
    pub fn overload_function<N: Name>(&mut self, name: N, num_args: c_int) -> Result<()> {
        let name = name.as_cstr()?;
        check(unsafe { ffi::sqlite3_overload_function(self.0, name.as_ptr(), num_args) })
    }

    /// Set the rowid returned by [`Connection::last_insert_rowid`].
    pub fn set_last_insert_rowid(&mut self, rowid: i64) {
        unsafe { ffi::sqlite3_set_last_insert_rowid(self.0, rowid) }
    }

    /// Get access to the underlying SQLite database connection handle.
    ///
    /// # Warning
    ///
    /// You should not need to use this function. If you do need to, please
    /// [open an issue on the rusqlite repository](https://github.com/rusqlite/rusqlite/issues) and describe
    /// your use case.
    ///
    /// # Safety
    ///
    /// This function is unsafe because it gives you raw access
    /// to the SQLite connection, and what you do with it could impact the
    /// safety of this `Connection`.
    pub unsafe fn handle(&mut self) -> *mut ffi::sqlite3 {
        self.0
    }
}

/// SQLite-owned header of a virtual table. This must be the first field of a
/// [`VTab`]. Initialize it with [`VTabBase::default`].
///
/// SQLite can update the reference count and error message even while a cursor
/// borrows the table. The header must therefore permit mutation through shared
/// references.
#[repr(transparent)]
#[derive(Default)]
pub struct VTabBase(std::cell::UnsafeCell<sqlite3_vtab>);

/// Eponymous-only virtual table instance trait.
///
/// SQLite may call back into the same table while a method is running. For
/// example, a shadow table write in [`UpdateVTab::insert`] can trigger
/// [`TransactionVTab::rollback`] before the write returns. Cursors can also
/// borrow the table across calls. Use interior mutability for table state
/// and account for reentry before holding a borrow or lock across SQLite calls.
///
/// # Safety
///
/// The first item in a struct implementing `VTab` must be
/// [`VTabBase`], and the struct must be `#[repr(C)]`.
///
/// ```rust,ignore
/// #[repr(C)]
/// struct MyTab {
///    /// Base class. Must be first
///    base: rusqlite::vtab::VTabBase,
///    /* Virtual table implementations will typically add additional fields */
/// }
/// ```
///
/// (See [SQLite doc](https://sqlite.org/c3ref/vtab.html))
pub unsafe trait VTab: Sized + Send {
    /// Client data passed to [`Connection::create_module`].
    type Aux: Send + Sync + 'static + RefUnwindSafe;
    /// Specific cursor implementation
    type Cursor<'a>: VTabCursor
    where
        Self: 'a;

    /// Whether this is a WITHOUT ROWID virtual table.
    /// If set to true, the generated CREATE TABLE statement _must_ include WITHOUT ROWID.
    const WITHOUT_ROWID: bool = false;

    /// Establish a new connection to an existing virtual table.
    ///
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xconnect_method))
    fn connect(
        db: &mut VTabConnection,
        aux: Option<&Self::Aux>,
        module_name: &str,
        database_name: &str,
        table_name: &str,
        args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)>;

    /// Determine the best way to access the virtual table.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xbestindex_method))
    /// Returning `Ok(false)` means unusable / `SQLITE_CONSTRAINT`.
    fn best_index(&self, info: &mut IndexInfo) -> Result<bool>;

    /// Create a new cursor used for accessing a virtual table.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xopen_method))
    fn open<'a>(&'a self) -> Result<Self::Cursor<'a>>;
}

/// Read-only virtual table instance trait.
///
/// (See [SQLite doc](https://sqlite.org/c3ref/vtab.html))
pub trait CreateVTab: VTab {
    /// For [`EponymousOnly`](VTabKind::EponymousOnly),
    /// [`create`](CreateVTab::create) and [`destroy`](CreateVTab::destroy) are
    /// not called
    const KIND: VTabKind;
    /// Create a new instance of a virtual table in response to a CREATE VIRTUAL
    /// TABLE statement. The `db` parameter is a pointer to the SQLite
    /// database connection that is executing the CREATE VIRTUAL TABLE
    /// statement.
    ///
    /// Call [`connect`](VTab::connect) by default.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xcreate_method))
    fn create(
        db: &mut VTabConnection,
        aux: Option<&Self::Aux>,
        module_name: &str,
        database_name: &str,
        table_name: &str,
        args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)> {
        Self::connect(db, aux, module_name, database_name, table_name, args)
    }

    /// Destroy the underlying table implementation. This method undoes the work
    /// of [`create`](CreateVTab::create).
    ///
    /// Do nothing by default.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xdestroy_method))
    fn destroy(&self) -> Result<()> {
        Ok(())
    }
}

/// Writable virtual table instance trait.
///
/// (See [SQLite doc](https://sqlite.org/vtab.html#xupdate))
pub trait UpdateVTab: CreateVTab {
    /// Delete rowid or PK
    fn delete(&self, arg: ValueRef<'_>) -> Result<()>;
    /// Insert: `args[0] == NULL: old rowid or PK, args[1]: new rowid or PK,
    /// args[2]: ...`
    ///
    /// Return the new rowid.
    /// If the VTab is a WITHOUT_ROWID table, then the returned "rowid" is ignored.
    // TODO Make the distinction between argv[1] == NULL and argv[1] != NULL ?
    fn insert(&self, args: &Inserts<'_>) -> Result<i64>;
    /// Update: `args[0] != NULL: old rowid or PK, args[1]: new row id or PK,
    /// args[2]: ...`
    fn update(&self, args: &Updates<'_>) -> Result<()>;
}

/// Virtual table that supports renaming via ALTER TABLE RENAME.
///
/// See [SQLite doc](https://sqlite.org/vtab.html#the_xrename_method)
pub trait RenameVTab: CreateVTab {
    /// Notify the virtual table that it will be given a new name.
    ///
    /// If this method returns `Ok(())`, SQLite renames the table.
    /// If this method returns an error, the renaming is prevented.
    fn rename(&self, new_name: &str) -> Result<()>;
}

/// Writable virtual table instance with transaction support trait.
///
/// See [SQLite doc](https://sqlite.org/vtab.html#the_xbegin_method)
pub trait TransactionVTab: UpdateVTab {
    /// Start a new transaction
    fn begin(&self) -> Result<()> {
        Ok(())
    }
    /// Begin two-phase commit
    fn sync(&self) -> Result<()> {
        Ok(())
    }
    /// Commit the current transaction
    fn commit(&self) -> Result<()> {
        Ok(())
    }
    /// Abandon the current transaction
    fn rollback(&self) -> Result<()> {
        Ok(())
    }
}

/// Virtual table with savepoint (nested transaction) support.
///
/// These methods are only called between [`TransactionVTab::begin`] and
/// [`TransactionVTab::commit`]/[`TransactionVTab::rollback`].
///
/// See [SQLite doc](https://sqlite.org/vtab.html#xsavepoint)
pub trait SavepointVTab: TransactionVTab {
    /// Save current state as savepoint N.
    ///
    /// A subsequent call to [`rollback_to`](Self::rollback_to) with the same N
    /// means the virtual table state should return to what it was when this
    /// method was called.
    fn savepoint(&self, savepoint_id: c_int) -> Result<()>;

    /// Invalidate all savepoints where N >= `savepoint_id`.
    fn release(&self, savepoint_id: c_int) -> Result<()>;

    /// Return to the state when [`savepoint`](Self::savepoint) was called with
    /// `savepoint_id`.
    ///
    /// This invalidates all savepoints with N > `savepoint_id`.
    fn rollback_to(&self, savepoint_id: c_int) -> Result<()>;
}

/// Virtual table that uses shadow tables.
///
/// Implement this trait to allow SQLite to identify shadow tables belonging
/// to this virtual table. When `SQLITE_DBCONFIG_DEFENSIVE` is enabled,
/// shadow tables become read-only for ordinary SQL statements.
///
/// See [SQLite doc](https://sqlite.org/vtab.html#the_xshadowname_method)
pub trait ShadowNameVTab {
    /// Returns `true` if the given suffix identifies a shadow table.
    ///
    /// For example, if your virtual table "foo" uses shadow tables named
    /// "foo_content" and "foo_index", this should return `true` for
    /// "content" and "index".
    fn shadow_name(suffix: &str) -> bool;
}

/// Virtual table that supports integrity checking.
///
/// Implement this trait to participate in `PRAGMA integrity_check` and
/// `PRAGMA quick_check`.
///
/// Requires SQLite >= 3.44.0.
///
/// See [SQLite doc](https://sqlite.org/vtab.html#the_xintegrity_method)
#[cfg(feature = "modern_sqlite")]
pub trait IntegrityVTab: VTab {
    /// Check the integrity of the virtual table content.
    ///
    /// - `schema`: The schema name ("main", "temp", etc.)
    /// - `table`: The virtual table name
    /// - `flags`: 0 for `integrity_check`, 1 for `quick_check`
    ///
    /// Return `Ok(None)` if no problems are found.
    /// Return `Ok(Some(message))` to report an integrity problem.
    /// Return `Err(...)` only if the integrity check itself fails (e.g., OOM).
    fn integrity(&self, schema: &str, table: &str, flags: c_int) -> Result<Option<String>>;
}

/// A wrapper for SQL functions that can be returned from [`FindFunctionVTab::find_function`].
///
/// This type stores a closure and provides the raw function pointer and user data
/// needed for xFindFunction. Store instances of this type in your virtual table
/// struct to ensure they remain valid for the vtab's lifetime.
///
/// Requires the `functions` feature.
///
/// # Example
///
/// ```rust,ignore
/// use rusqlite::vtab::{VTabBase, VTabFunc, FindFunctionResult};
///
/// #[repr(C)]
/// struct MyVTab {
///     base: VTabBase,
///     // Store the function to keep it alive
///     my_func: VTabFunc<fn(&mut functions::Context<'_>) -> Result<i64>>,
/// }
///
/// impl MyVTab {
///     fn new() -> Self {
///         Self {
///             base: Default::default(),
///             my_func: VTabFunc::new(|ctx| {
///                 let val: i64 = ctx.get(0)?;
///                 Ok(val * 2)
///             }),
///         }
///     }
/// }
/// ```
#[cfg(feature = "functions")]
pub struct VTabFunc<F> {
    func: F,
}

#[cfg(feature = "functions")]
impl<F, T> VTabFunc<F>
where
    F: Fn(&mut crate::functions::Context<'_>) -> Result<T>,
    T: crate::functions::SqlFnOutput,
{
    /// Create a new virtual table function wrapper.
    ///
    /// The closure receives a [`functions::Context`](crate::functions::Context)
    /// and should return a [`Result<T>`] where `T` implements
    /// [`SqlFnOutput`](crate::functions::SqlFnOutput).
    pub fn new(func: F) -> Self {
        Self { func }
    }

    /// Get a [`FindFunctionResult::Overload`] that can be returned from
    /// [`FindFunctionVTab::find_function`].
    pub fn as_overload(&self) -> FindFunctionResult {
        FindFunctionResult::Overload {
            func: call_boxed_closure::<F, T>,
            user_data: (&self.func as *const F).cast_mut().cast(),
        }
    }

    /// Get a [`FindFunctionResult::Indexable`] that can be returned from
    /// [`FindFunctionVTab::find_function`].
    ///
    /// The `function_idx` value will appear in `IndexInfo::operator`
    /// during [`VTab::best_index`] as the value of [`IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_FUNCTION`].
    pub fn as_indexable(&self, function_idx: u8) -> FindFunctionResult {
        FindFunctionResult::Indexable {
            func: call_boxed_closure::<F, T>,
            user_data: (&self.func as *const F).cast_mut().cast(),
            function_idx,
        }
    }
}

/// Result of [`FindFunctionVTab::find_function`].
///
/// Specifies how to overload a function within a virtual table query.
///
/// For a high-level API, use [`VTabFunc`] (requires `functions` feature) to
/// create these values from closures. The raw variants are available for
/// advanced use cases or when the `functions` feature is not enabled.
#[derive(Clone, Copy)]
pub enum FindFunctionResult {
    /// No function overload; use the default function.
    None,
    /// Overload the function with the provided implementation.
    ///
    /// The function pointer and user data will be used instead of
    /// the default SQL function.
    ///
    /// For a safer API, use [`VTabFunc::as_overload`].
    Overload {
        /// The function implementation (same signature as scalar functions).
        func: unsafe extern "C" fn(
            ctx: *mut ffi::sqlite3_context,
            argc: c_int,
            argv: *mut *mut ffi::sqlite3_value,
        ),
        /// User data passed to the function as `sqlite3_user_data()`.
        ///
        /// Must remain valid for the lifetime of the virtual table.
        user_data: *mut c_void,
    },
    /// Overload the function and mark it as indexable.
    ///
    /// This enables the function to be used in WHERE clauses with
    /// optimization support (e.g., `WHERE geopoly_overlap(col, ?)`).
    ///
    /// The `constraint_op` must be `SQLITE_INDEX_CONSTRAINT_FUNCTION`.
    /// This value will appear in `sqlite3_index_info.aConstraint[].op` during
    /// [`VTab::best_index`].
    ///
    /// For a safer API, use [`VTabFunc::as_indexable`].
    ///
    /// Requires SQLite >= 3.25.0.
    Indexable {
        /// The function implementation.
        func: unsafe extern "C" fn(
            ctx: *mut ffi::sqlite3_context,
            argc: c_int,
            argv: *mut *mut ffi::sqlite3_value,
        ),
        /// User data passed to the function.
        user_data: *mut c_void,
        /// Function index which will be passed as `SQLITE_INDEX_CONSTRAINT_FUNCTION` to [`VTab::best_index`].
        function_idx: u8,
    },
}

/// Virtual table with function overloading support.
///
/// Implement this trait to allow the virtual table to provide custom
/// implementations of SQL functions when used with this table's columns.
///
/// This is used during `sqlite3_prepare()` to check if the virtual table
/// wants to overload a function. The function is only considered for
/// overloading when a column from this virtual table is the first argument.
///
/// See [SQLite doc](https://sqlite.org/vtab.html#the_xfindfunction_method)
pub trait FindFunctionVTab: VTab {
    /// Check if the virtual table wants to overload a function.
    ///
    /// - `n_arg`: Number of arguments the function is called with
    /// - `name`: Name of the function being looked up
    ///
    /// Return [`FindFunctionResult::None`] if no overloading is desired.
    /// Return [`FindFunctionResult::Overload`] to provide a custom implementation.
    /// Return [`FindFunctionResult::Indexable`] to provide a custom implementation
    /// (requires SQLite >= 3.25.0).
    fn find_function(&self, n_arg: c_int, name: &str) -> FindFunctionResult;
}

/// Index constraint operator.
/// See [Virtual Table Constraint Operator Codes](https://sqlite.org/c3ref/c_index_constraint_eq.html) for details.
#[derive(Debug, Eq, PartialEq, Copy, Clone)]
#[allow(missing_docs)]
#[expect(non_camel_case_types)]
#[non_exhaustive]
pub enum IndexConstraintOp {
    /// Unknown/unsupported index constraint which should be ignored
    UNKNOWN(u8),
    SQLITE_INDEX_CONSTRAINT_EQ,
    SQLITE_INDEX_CONSTRAINT_GT,
    SQLITE_INDEX_CONSTRAINT_LE,
    SQLITE_INDEX_CONSTRAINT_LT,
    SQLITE_INDEX_CONSTRAINT_GE,
    SQLITE_INDEX_CONSTRAINT_MATCH,
    SQLITE_INDEX_CONSTRAINT_LIKE,         // 3.10.0
    SQLITE_INDEX_CONSTRAINT_GLOB,         // 3.10.0
    SQLITE_INDEX_CONSTRAINT_REGEXP,       // 3.10.0
    SQLITE_INDEX_CONSTRAINT_NE,           // 3.21.0
    SQLITE_INDEX_CONSTRAINT_ISNOT,        // 3.21.0
    SQLITE_INDEX_CONSTRAINT_ISNOTNULL,    // 3.21.0
    SQLITE_INDEX_CONSTRAINT_ISNULL,       // 3.21.0
    SQLITE_INDEX_CONSTRAINT_IS,           // 3.21.0
    SQLITE_INDEX_CONSTRAINT_LIMIT,        // 3.38.0
    SQLITE_INDEX_CONSTRAINT_OFFSET,       // 3.38.0
    SQLITE_INDEX_CONSTRAINT_FUNCTION(u8), // 3.25.0
}

const SQLITE_INDEX_CONSTRAINT_FUNCTION: u8 = 150;

impl From<u8> for IndexConstraintOp {
    fn from(code: u8) -> Self {
        match code {
            2 => Self::SQLITE_INDEX_CONSTRAINT_EQ,
            4 => Self::SQLITE_INDEX_CONSTRAINT_GT,
            8 => Self::SQLITE_INDEX_CONSTRAINT_LE,
            16 => Self::SQLITE_INDEX_CONSTRAINT_LT,
            32 => Self::SQLITE_INDEX_CONSTRAINT_GE,
            64 => Self::SQLITE_INDEX_CONSTRAINT_MATCH,
            65 => Self::SQLITE_INDEX_CONSTRAINT_LIKE,
            66 => Self::SQLITE_INDEX_CONSTRAINT_GLOB,
            67 => Self::SQLITE_INDEX_CONSTRAINT_REGEXP,
            68 => Self::SQLITE_INDEX_CONSTRAINT_NE,
            69 => Self::SQLITE_INDEX_CONSTRAINT_ISNOT,
            70 => Self::SQLITE_INDEX_CONSTRAINT_ISNOTNULL,
            71 => Self::SQLITE_INDEX_CONSTRAINT_ISNULL,
            72 => Self::SQLITE_INDEX_CONSTRAINT_IS,
            73 => Self::SQLITE_INDEX_CONSTRAINT_LIMIT,
            74 => Self::SQLITE_INDEX_CONSTRAINT_OFFSET,
            v if v >= SQLITE_INDEX_CONSTRAINT_FUNCTION => {
                Self::SQLITE_INDEX_CONSTRAINT_FUNCTION(v - SQLITE_INDEX_CONSTRAINT_FUNCTION)
            }
            v => Self::UNKNOWN(v),
        }
    }
}

impl From<IndexConstraintOp> for u8 {
    fn from(value: IndexConstraintOp) -> u8 {
        match value {
            IndexConstraintOp::UNKNOWN(v) => v,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ => 2,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GT => 4,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LE => 8,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LT => 16,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GE => 32,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_MATCH => 64,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIKE => 65,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GLOB => 66,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_REGEXP => 67,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_NE => 68,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_ISNOT => 69,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_ISNOTNULL => 70,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_ISNULL => 71,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_IS => 72,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIMIT => 73,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_OFFSET => 74,
            IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_FUNCTION(v) => {
                v + SQLITE_INDEX_CONSTRAINT_FUNCTION
            }
        }
    }
}

bitflags::bitflags! {
    /// Virtual table scan flags
    /// See [Function Flags](https://sqlite.org/c3ref/c_index_scan_unique.html) for details.
    #[repr(C)]
    #[derive(Copy, Clone, Debug)]
    pub struct IndexFlags: c_int {
        /// Default
        const NONE     = 0;
        /// Scan visits at most 1 row.
        const SQLITE_INDEX_SCAN_UNIQUE  = ffi::SQLITE_INDEX_SCAN_UNIQUE;
        /// Display idxNum as hex in EXPLAIN QUERY PLAN
        const SQLITE_INDEX_SCAN_HEX  = 0x0000_0002; // 3.47.0
    }
}

/// Pass information into and receive the reply from the
/// [`VTab::best_index`] method.
///
/// (See [SQLite doc](http://sqlite.org/c3ref/index_info.html))
#[derive(Debug)]
pub struct IndexInfo(*mut ffi::sqlite3_index_info);

impl IndexInfo {
    /// Iterate on index constraint and its associated usage.
    #[inline]
    pub fn constraints_and_usages(&mut self) -> IndexConstraintAndUsageIter<'_> {
        let constraints = unsafe { from_raw_parts((*self.0).aConstraint, (*self.0).nConstraint) };
        let constraint_usages =
            unsafe { from_raw_parts_mut((*self.0).aConstraintUsage, (*self.0).nConstraint) };
        IndexConstraintAndUsageIter {
            iter: constraints.iter().zip(constraint_usages.iter_mut()),
        }
    }

    /// Record WHERE clause constraints.
    #[inline]
    #[must_use]
    pub fn constraints(&self) -> IndexConstraintIter<'_> {
        let constraints = unsafe { from_raw_parts((*self.0).aConstraint, (*self.0).nConstraint) };
        IndexConstraintIter {
            iter: constraints.iter(),
        }
    }

    /// Information about the ORDER BY clause.
    #[inline]
    #[must_use]
    pub fn order_bys(&self) -> OrderByIter<'_> {
        let order_bys = unsafe { from_raw_parts((*self.0).aOrderBy, (*self.0).nOrderBy) };
        OrderByIter {
            iter: order_bys.iter(),
        }
    }

    /// Number of terms in the ORDER BY clause
    #[inline]
    #[must_use]
    pub fn num_of_order_by(&self) -> usize {
        unsafe { (*self.0).nOrderBy as usize }
    }

    /// Information about what parameters to pass to [`VTabCursor::filter`].
    ///
    /// # Panics
    ///
    /// Will panic if `constraint_idx` is greater than or equal to
    /// [`crate::ffi::sqlite3_index_info::nConstraint`].
    #[inline]
    pub fn constraint_usage(&mut self, constraint_idx: usize) -> IndexConstraintUsage<'_> {
        self.check_constraint_index(constraint_idx).unwrap();
        let constraint_usages =
            unsafe { from_raw_parts_mut((*self.0).aConstraintUsage, (*self.0).nConstraint) };
        IndexConstraintUsage(&mut constraint_usages[constraint_idx])
    }

    /// Number used to identify the index
    #[inline]
    pub fn set_idx_num(&mut self, idx_num: c_int) {
        unsafe {
            (*self.0).idxNum = idx_num;
        }
    }

    /// String used to identify the index
    pub fn set_idx_str(&mut self, idx_str: &str) -> Result<()> {
        unsafe {
            if (*self.0).needToFreeIdxStr == 1 {
                sqlite3_free((*self.0).idxStr.cast());
                // Like SQLite's own freeIdxStr(): clear the pointer and the
                // ownership flag together. If the allocation below fails,
                // SQLite and xFilter then see NULL instead of a dangling
                // pointer.
                (*self.0).idxStr = ptr::null_mut();
                (*self.0).needToFreeIdxStr = 0;
            }
            (*self.0).idxStr = alloc(ptr::null_mut(), idx_str)?;
            (*self.0).needToFreeIdxStr = 1;
        }
        Ok(())
    }

    /// String used to identify the index
    pub fn set_idx_cstr(&mut self, idx_str: &'static CStr) {
        unsafe {
            if (*self.0).needToFreeIdxStr == 1 {
                sqlite3_free((*self.0).idxStr.cast());
            }
            (*self.0).idxStr = idx_str.as_ptr().cast_mut();
            (*self.0).needToFreeIdxStr = 0;
        }
    }

    /// True if output is already ordered
    #[inline]
    pub fn set_order_by_consumed(&mut self, order_by_consumed: bool) {
        unsafe {
            (*self.0).orderByConsumed = c_int::from(order_by_consumed);
        }
    }

    /// Estimated cost of using this index
    #[inline]
    pub fn set_estimated_cost(&mut self, estimated_ost: f64) {
        unsafe {
            (*self.0).estimatedCost = estimated_ost;
        }
    }

    /// Estimated number of rows returned.
    #[inline]
    pub fn set_estimated_rows(&mut self, estimated_rows: i64) {
        unsafe {
            (*self.0).estimatedRows = estimated_rows;
        }
    }

    /// Mask of `SQLITE_INDEX_SCAN_*` flags.
    #[inline]
    pub fn set_idx_flags(&mut self, flags: IndexFlags) {
        unsafe { (*self.0).idxFlags = flags.bits() };
    }

    /// Mask of columns used by statement
    #[inline]
    #[must_use]
    pub fn col_used(&self) -> u64 {
        unsafe { (*self.0).colUsed }
    }

    /// Determine the collation for a virtual table constraint
    pub fn collation(&self, constraint_idx: usize) -> Result<&str> {
        let idx = constraint_idx as c_int;
        let collation = unsafe { ffi::sqlite3_vtab_collation(self.0, idx) };
        if collation.is_null() {
            return Err(err!(ffi::SQLITE_MISUSE, "{constraint_idx} is out of range"));
        }
        Ok(unsafe { CStr::from_ptr(collation) }.to_str()?)
    }

    /// Determine if a virtual table query is DISTINCT
    #[must_use]
    pub fn distinct(&self) -> DistinctMode {
        match unsafe { ffi::sqlite3_vtab_distinct(self.0) } {
            0 => DistinctMode::Ordered,
            1 => DistinctMode::Grouped,
            2 => DistinctMode::Distinct,
            3 => DistinctMode::DistinctOrdered,
            _ => DistinctMode::Ordered,
        }
    }

    /// Constraint value
    pub fn rhs_value(&self, constraint_idx: usize) -> Result<Option<ValueRef<'_>>> {
        let idx = constraint_idx as c_int;
        let mut p_value: *mut sqlite3_value = ptr::null_mut();
        let rc = unsafe { ffi::sqlite3_vtab_rhs_value(self.0, idx, &raw mut p_value) };
        if rc == ffi::SQLITE_NOTFOUND {
            return Ok(None);
        }
        check(rc)?;
        assert!(!p_value.is_null());
        Ok(Some(unsafe { ValueRef::from_value(p_value) }))
    }

    /// Identify IN constraints
    pub fn is_in_constraint(&self, constraint_idx: usize) -> Result<bool> {
        self.check_constraint_index(constraint_idx)?;
        let idx = constraint_idx as c_int;
        Ok(unsafe { ffi::sqlite3_vtab_in(self.0, idx, -1) != 0 })
    }

    /// Handle IN constraints
    pub fn set_in_constraint(&mut self, constraint_idx: usize, filter_all: bool) -> Result<bool> {
        self.check_constraint_index(constraint_idx)?;
        let idx = constraint_idx as c_int;
        Ok(unsafe { ffi::sqlite3_vtab_in(self.0, idx, c_int::from(filter_all)) != 0 })
    }

    fn check_constraint_index(&self, idx: usize) -> Result<()> {
        if idx >= unsafe { (*self.0).nConstraint } as usize {
            return Err(err!(ffi::SQLITE_MISUSE, "{idx} is out of range"));
        }
        Ok(())
    }
}

/// Determine if a virtual table query is DISTINCT
#[non_exhaustive]
#[derive(Debug, Eq, PartialEq)]
pub enum DistinctMode {
    /// This is the default expectation.
    Ordered,
    /// This mode is used when the query planner is doing a GROUP BY.
    Grouped,
    /// This mode is used for a DISTINCT query.
    Distinct,
    /// This mode is used for queries that have both DISTINCT and ORDER BY clauses.
    DistinctOrdered,
}

/// Iterate on index constraint and its associated usage.
pub struct IndexConstraintAndUsageIter<'a> {
    iter: std::iter::Zip<
        slice::Iter<'a, ffi::sqlite3_index_constraint>,
        slice::IterMut<'a, ffi::sqlite3_index_constraint_usage>,
    >,
}

impl<'a> Iterator for IndexConstraintAndUsageIter<'a> {
    type Item = (IndexConstraint<'a>, IndexConstraintUsage<'a>);

    #[inline]
    fn next(&mut self) -> Option<(IndexConstraint<'a>, IndexConstraintUsage<'a>)> {
        self.iter
            .next()
            .map(|raw| (IndexConstraint(raw.0), IndexConstraintUsage(raw.1)))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

/// `feature = "vtab"`
pub struct IndexConstraintIter<'a> {
    iter: slice::Iter<'a, ffi::sqlite3_index_constraint>,
}

impl<'a> Iterator for IndexConstraintIter<'a> {
    type Item = IndexConstraint<'a>;

    #[inline]
    fn next(&mut self) -> Option<IndexConstraint<'a>> {
        self.iter.next().map(IndexConstraint)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

/// WHERE clause constraint.
pub struct IndexConstraint<'a>(&'a ffi::sqlite3_index_constraint);

impl IndexConstraint<'_> {
    /// Column constrained.  -1 for ROWID
    #[inline]
    #[must_use]
    pub fn column(&self) -> c_int {
        self.0.iColumn
    }

    /// Constraint operator
    #[inline]
    #[must_use]
    pub fn operator(&self) -> IndexConstraintOp {
        IndexConstraintOp::from(self.0.op)
    }

    /// True if this constraint is usable
    #[inline]
    #[must_use]
    pub fn is_usable(&self) -> bool {
        self.0.usable != 0
    }
}

/// Information about what parameters to pass to
/// [`VTabCursor::filter`].
pub struct IndexConstraintUsage<'a>(&'a mut ffi::sqlite3_index_constraint_usage);

impl IndexConstraintUsage<'_> {
    /// if `argv_index` > 0, constraint is part of argv to
    /// [`VTabCursor::filter`]
    #[inline]
    pub fn set_argv_index(&mut self, argv_index: c_int) {
        self.0.argvIndex = argv_index;
    }

    /// if `omit`, do not code a test for this constraint
    #[inline]
    pub fn set_omit(&mut self, omit: bool) {
        self.0.omit = std::ffi::c_uchar::from(omit);
    }
}

/// `feature = "vtab"`
pub struct OrderByIter<'a> {
    iter: slice::Iter<'a, ffi::sqlite3_index_orderby>,
}

impl<'a> Iterator for OrderByIter<'a> {
    type Item = OrderBy<'a>;

    #[inline]
    fn next(&mut self) -> Option<OrderBy<'a>> {
        self.iter.next().map(OrderBy)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

/// A column of the ORDER BY clause.
pub struct OrderBy<'a>(&'a ffi::sqlite3_index_orderby);

impl OrderBy<'_> {
    /// Column number
    #[inline]
    #[must_use]
    pub fn column(&self) -> c_int {
        self.0.iColumn
    }

    /// True for DESC.  False for ASC.
    #[inline]
    #[must_use]
    pub fn is_order_by_desc(&self) -> bool {
        self.0.desc != 0
    }
}

/// Virtual table cursor trait.
///
/// # Safety
///
/// Implementations must be like:
/// ```rust,ignore
/// #[repr(C)]
/// struct MyTabCursor {
///    /// Base class. Must be first
///    base: rusqlite::vtab::sqlite3_vtab_cursor,
///    /* Virtual table implementations will typically add additional fields */
/// }
/// ```
///
/// (See [SQLite doc](https://sqlite.org/c3ref/vtab_cursor.html))
pub unsafe trait VTabCursor: Sized {
    /// Begin a search of a virtual table.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xfilter_method))
    fn filter(
        &mut self,
        idx_num: c_int,
        idx_str: Option<&CStr>,
        args: &mut Filters<'_>,
    ) -> Result<()>;
    /// Advance cursor to the next row of a result set initiated by
    /// [`filter`](VTabCursor::filter). (See [SQLite doc](https://sqlite.org/vtab.html#the_xnext_method))
    fn next(&mut self) -> Result<()>;
    /// Must return `false` if the cursor currently points to a valid row of
    /// data, or `true` otherwise.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xeof_method))
    fn eof(&self) -> bool;
    /// Find the value for the `i`-th column of the current row.
    /// `i` is zero-based so the first column is numbered 0.
    /// May return its result back to SQLite using one of the specified `ctx`.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xcolumn_method))
    fn column(&self, ctx: &mut Context, i: c_int) -> Result<()>;
    /// Return the rowid of row that the cursor is currently pointing at.
    /// Will not be called if the vtab is WITHOUT ROWID.
    /// (See [SQLite doc](https://sqlite.org/vtab.html#the_xrowid_method))
    fn rowid(&self) -> Result<i64>;
}

/// Context is used by [`VTabCursor::column`] to specify the
/// cell value.
pub struct Context(*mut sqlite3_context);

impl Context {
    /// Set current cell value
    #[inline]
    pub fn set_result<T: ToSql>(&mut self, value: T) -> Result<()> {
        value.into_sql(Assign::ctx((self.0, &[])))
    }

    /// Determine if column access is for UPDATE
    #[inline]
    #[must_use]
    pub fn no_change(&self) -> bool {
        unsafe { ffi::sqlite3_vtab_nochange(self.0) != 0 }
    }

    /// Get the db connection handle via [sqlite3_context_db_handle](https://www.sqlite.org/c3ref/context_db_handle.html)
    ///
    /// # Safety
    ///
    /// This function is unsafe because improper use may impact the Connection.
    pub unsafe fn get_connection(&self) -> Result<ConnectionRef<'_>> {
        Ok(ConnectionRef {
            conn: unsafe {
                let handle = ffi::sqlite3_context_db_handle(self.0);
                Connection::from_handle(handle)?
            },
            phantom: PhantomData,
        })
    }
}

/// A reference to a connection handle with a lifetime bound to context.
pub struct ConnectionRef<'ctx> {
    // comes from Connection::from_handle(sqlite3_context_db_handle(...))
    // and is non-owning
    conn: Connection,
    phantom: PhantomData<&'ctx Context>,
}

impl Deref for ConnectionRef<'_> {
    type Target = Connection;

    #[inline]
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

/// Wrapper to [`VTabCursor::filter`] arguments, the values
/// requested by [`VTab::best_index`].
pub struct Filters<'a> {
    values: Values<'a>,
}
impl<'a> Deref for Filters<'a> {
    type Target = Values<'a>;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}
impl<'a> DerefMut for Filters<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.values
    }
}

impl Filters<'_> {
    /// Find all elements on the right-hand side of an IN constraint
    ///
    /// # Panics
    ///
    /// Will panic if `idx` is greater than or equal to
    /// [`self.len()`](crate::types::Values::len).
    pub fn in_values(&self, idx: usize) -> Result<InValues<'_>> {
        assert!(idx < self.len());
        let list = self.args[idx];
        Ok(InValues {
            list,
            phantom: PhantomData,
            first: true,
            item: None,
        })
    }
}

/// IN values
pub struct InValues<'a> {
    list: *mut sqlite3_value,
    phantom: PhantomData<Filters<'a>>,
    first: bool,
    item: Option<&'a RawValue>,
}
impl<'a> fallible_streaming_iterator::FallibleStreamingIterator for InValues<'a> {
    type Error = Error;
    type Item = RawValue;

    fn advance(&mut self) -> Result<()> {
        let mut val: *mut sqlite3_value = ptr::null_mut();
        let rc = unsafe {
            if self.first {
                self.first = false;
                ffi::sqlite3_vtab_in_first(self.list, &raw mut val)
            } else {
                ffi::sqlite3_vtab_in_next(self.list, &raw mut val)
            }
        };
        match rc {
            ffi::SQLITE_OK => {
                self.item = Some(unsafe { RawValue::from_ptr(val) });
                Ok(())
            }
            ffi::SQLITE_DONE => {
                self.item = None;
                Ok(())
            }
            _ => Err(error_from_sqlite_code(rc, None)),
        }
    }

    fn get(&self) -> Option<&Self::Item> {
        self.item
    }
}

/// Wrapper to [`UpdateVTab::insert`] arguments
pub struct Inserts<'a> {
    values: Values<'a>,
}
impl<'a> Deref for Inserts<'a> {
    type Target = Values<'a>;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}
impl Inserts<'_> {
    /// Determine the virtual table conflict policy
    ///
    /// # Safety
    /// This function is unsafe because it uses raw pointer
    #[must_use]
    pub unsafe fn on_conflict(&self, db: *mut ffi::sqlite3) -> ConflictMode {
        ConflictMode::from(unsafe { ffi::sqlite3_vtab_on_conflict(db) })
    }
}

/// Wrapper to [`UpdateVTab::update`] arguments
pub struct Updates<'a> {
    values: Values<'a>,
}
impl<'a> Deref for Updates<'a> {
    type Target = Values<'a>;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}
impl Updates<'_> {
    /// Returns `true` if and only
    /// - if the column corresponding to `idx` is unchanged by the UPDATE operation that the [`UpdateVTab::update`] method call was invoked to implement
    /// - and if and the prior [`VTabCursor::column`] method call that was invoked to extract the value for that column returned without setting a result.
    ///
    /// # Panics
    ///
    /// Will panic if `idx` is greater than or equal to
    /// [`self.len()`](crate::types::Values::len).
    #[inline]
    #[must_use]
    pub fn no_change(&self, idx: usize) -> bool {
        assert!(idx < self.values.len());
        unsafe { ffi::sqlite3_value_nochange(self.values.args[idx]) != 0 }
    }

    /// Determine the virtual table conflict policy
    ///
    /// # Safety
    /// This function is unsafe because it uses raw pointer
    #[must_use]
    pub unsafe fn on_conflict(&self, db: *mut ffi::sqlite3) -> ConflictMode {
        ConflictMode::from(unsafe { ffi::sqlite3_vtab_on_conflict(db) })
    }
}

/// Conflict resolution modes
#[non_exhaustive]
#[derive(Debug, Eq, PartialEq)]
pub enum ConflictMode {
    /// `SQLITE_ROLLBACK`
    Rollback,
    /// `SQLITE_IGNORE`
    Ignore,
    /// `SQLITE_FAIL`
    Fail,
    /// `SQLITE_ABORT`
    Abort,
    /// `SQLITE_REPLACE`
    Replace,
}
impl From<c_int> for ConflictMode {
    fn from(value: c_int) -> Self {
        match value {
            ffi::SQLITE_ROLLBACK => ConflictMode::Rollback,
            ffi::SQLITE_IGNORE => ConflictMode::Ignore,
            ffi::SQLITE_FAIL => ConflictMode::Fail,
            ffi::SQLITE_ABORT => ConflictMode::Abort,
            ffi::SQLITE_REPLACE => ConflictMode::Replace,
            _ => unreachable!("sqlite3_vtab_on_conflict returned invalid value"),
        }
    }
}

impl Connection {
    /// Register a virtual table implementation.
    ///
    /// Step 3 of [Creating New Virtual Table
    /// Implementations](https://sqlite.org/vtab.html#creating_new_virtual_table_implementations).
    #[inline]
    pub fn create_module<T: VTab, M: Name>(
        &self,
        module_name: M,
        module: &'static Module<T>,
        aux: Option<T::Aux>,
    ) -> Result<()> {
        self.db.borrow_mut().create_module(module_name, module, aux)
    }
}

impl InnerConnection {
    fn create_module<T: VTab, M: Name>(
        &mut self,
        module_name: M,
        module: &'static Module<T>,
        aux: Option<T::Aux>,
    ) -> Result<()> {
        let c_name = module_name.as_cstr()?;
        let r = match aux {
            Some(aux) => {
                let boxed_aux: *mut T::Aux = Box::into_raw(Box::new(aux));
                unsafe {
                    ffi::sqlite3_create_module_v2(
                        self.db(),
                        c_name.as_ptr(),
                        &raw const module.base,
                        boxed_aux.cast::<c_void>(),
                        Some(free_boxed_value::<T::Aux>),
                    )
                }
            }
            None => unsafe {
                ffi::sqlite3_create_module_v2(
                    self.db(),
                    c_name.as_ptr(),
                    &raw const module.base,
                    ptr::null_mut(),
                    None,
                )
            },
        };
        self.decode_result(r)
    }
}

/// Escape double-quote (`"`) character occurrences by
/// doubling them (`""`).
#[must_use]
pub fn escape_double_quote(identifier: &str) -> Cow<'_, str> {
    if identifier.contains('"') {
        // escape quote by doubling them
        Owned(identifier.replace('"', "\"\""))
    } else {
        Borrowed(identifier)
    }
}
/// Dequote string
#[must_use]
pub fn dequote(mut s: &str) -> Cow<'_, str> {
    let mut chars = s.chars();
    let (Some(first), Some(last)) = (chars.next(), chars.next_back()) else {
        return Borrowed(s);
    };
    if (first == '"' || first == '\'' || first == '`' || first == '[')
        && (last == first || first == '[' && last == ']')
    {
        s = chars.as_str();
        if first != '[' && s.contains(first) {
            // handle inner escaped quote(s)
            let mut owned = String::with_capacity(s.len());
            let mut escaped = false;
            for c in s.chars() {
                if c == first {
                    if !escaped {
                        escaped = true;
                        continue;
                    }
                    escaped = false;
                } else if escaped {
                    // not properly escaped
                    return Borrowed(s);
                }
                owned.push(c);
            }
            if !escaped {
                return Owned(owned);
            }
        }
    }
    Borrowed(s)
}
/// The boolean can be one of:
/// ```text
/// 1 yes true on
/// 0 no false off
/// ```
#[must_use]
pub fn parse_boolean(s: &str) -> Option<bool> {
    if s.eq_ignore_ascii_case("yes")
        || s.eq_ignore_ascii_case("on")
        || s.eq_ignore_ascii_case("true")
        || s.eq("1")
    {
        Some(true)
    } else if s.eq_ignore_ascii_case("no")
        || s.eq_ignore_ascii_case("off")
        || s.eq_ignore_ascii_case("false")
        || s.eq("0")
    {
        Some(false)
    } else {
        None
    }
}

/// `<param_name>=['"`[]?<param_value>['"`]]?` => `(<param_name>, <param_value>)`
pub fn parameter(arg: &str) -> Result<(&str, Cow<'_, str>)> {
    let arg = arg.trim();
    match arg.split_once('=') {
        Some((key, value)) => {
            let param = key.trim();
            let value = dequote(value.trim());
            Ok((param, value))
        }
        _ => Err(Error::ModuleError(format!("illegal argument: '{arg}'"))),
    }
}

unsafe extern "C" fn rust_create<T>(
    db: *mut ffi::sqlite3,
    aux: *mut c_void,
    argc: c_int,
    argv: *const *const c_char,
    pp_vtab: *mut *mut sqlite3_vtab,
    err_msg: *mut *mut c_char,
) -> c_int
where
    T: CreateVTab,
{
    let aux = aux.cast::<T::Aux>();
    unsafe {
        let vec = match args(argv, argc) {
            Ok(vec) => vec,
            Err(e) => return to_sqlite_error(db, &e, err_msg),
        };
        match catch_unwind(|| {
            let mut conn = VTabConnection(db);
            T::create(&mut conn, aux.as_ref(), vec[0], vec[1], vec[2], &vec[3..])
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok((sql, vtab)) => {
                let rc = ffi::sqlite3_declare_vtab(db, sql.as_ptr());
                if rc == ffi::SQLITE_OK {
                    let boxed_vtab: *mut T = Box::into_raw(Box::new(vtab));
                    *pp_vtab = boxed_vtab.cast::<sqlite3_vtab>();
                    ffi::SQLITE_OK
                } else {
                    let err = error_from_sqlite_code(rc, None);
                    to_sqlite_error(db, &err, err_msg)
                }
            }
            Err(err) => to_sqlite_error(db, &err, err_msg),
        }
    }
}

fn args<'a>(argv: *const *const c_char, argc: c_int) -> Result<Vec<&'a str>> {
    unsafe {
        let args = from_raw_parts(argv, argc);
        args.iter()
            .map(|&cs| CStr::from_ptr(cs).to_str())
            .collect::<std::result::Result<Vec<&'a str>, Utf8Error>>()
            .map_err(Error::from)
    }
}

unsafe extern "C" fn rust_connect<T>(
    db: *mut ffi::sqlite3,
    aux: *mut c_void,
    argc: c_int,
    argv: *const *const c_char,
    pp_vtab: *mut *mut sqlite3_vtab,
    err_msg: *mut *mut c_char,
) -> c_int
where
    T: VTab,
{
    let aux = aux.cast::<T::Aux>();
    unsafe {
        let vec = match args(argv, argc) {
            Ok(vec) => vec,
            Err(e) => return to_sqlite_error(db, &e, err_msg),
        };
        match catch_unwind(|| {
            let mut conn = VTabConnection(db);
            T::connect(&mut conn, aux.as_ref(), vec[0], vec[1], vec[2], &vec[3..])
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok((sql, vtab)) => {
                let rc = ffi::sqlite3_declare_vtab(db, sql.as_ptr());
                if rc == ffi::SQLITE_OK {
                    let boxed_vtab: *mut T = Box::into_raw(Box::new(vtab));
                    *pp_vtab = boxed_vtab.cast::<sqlite3_vtab>();
                    ffi::SQLITE_OK
                } else {
                    let err = error_from_sqlite_code(rc, None);
                    to_sqlite_error(db, &err, err_msg)
                }
            }
            Err(err) => to_sqlite_error(db, &err, err_msg),
        }
    }
}

unsafe extern "C" fn rust_best_index<T>(
    vtab: *mut sqlite3_vtab,
    info: *mut ffi::sqlite3_index_info,
) -> c_int
where
    T: VTab,
{
    unsafe {
        match catch_unwind(|| {
            let vt = vtab.cast::<T>();
            let mut idx_info = IndexInfo(info);
            (*vt).best_index(&mut idx_info)
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok(true) => ffi::SQLITE_OK,
            Ok(false) => ffi::SQLITE_CONSTRAINT,
            err => vtab_error(vtab, err),
        }
    }
}

unsafe extern "C" fn rust_disconnect<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: VTab,
{
    if vtab.is_null() {
        return ffi::SQLITE_OK;
    }
    let vtab = vtab.cast::<T>();
    drop(unsafe { Box::from_raw(vtab) });
    ffi::SQLITE_OK
}

unsafe extern "C" fn rust_destroy<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: CreateVTab,
{
    if vtab.is_null() {
        return ffi::SQLITE_OK;
    }
    unsafe {
        match catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).destroy()
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok(()) => {
                let vt = vtab.cast::<T>();
                drop(Box::from_raw(vt));
                ffi::SQLITE_OK
            }
            err => vtab_error(vtab, err),
        }
    }
}

unsafe extern "C" fn rust_open<T>(
    vtab: *mut sqlite3_vtab,
    pp_cursor: *mut *mut sqlite3_vtab_cursor,
) -> c_int
where
    T: VTab,
{
    unsafe {
        match catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).open()
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok(cursor) => {
                let boxed_cursor: *mut T::Cursor<'_> = Box::into_raw(Box::new(cursor));
                *pp_cursor = boxed_cursor.cast::<sqlite3_vtab_cursor>();
                ffi::SQLITE_OK
            }
            err => vtab_error(vtab, err),
        }
    }
}

unsafe extern "C" fn rust_close<C>(cursor: *mut sqlite3_vtab_cursor) -> c_int
where
    C: VTabCursor,
{
    let cr = cursor.cast::<C>();
    drop(unsafe { Box::from_raw(cr) });
    ffi::SQLITE_OK
}

unsafe extern "C" fn rust_filter<C>(
    cursor: *mut sqlite3_vtab_cursor,
    idx_num: c_int,
    idx_str: *const c_char,
    argc: c_int,
    argv: *mut *mut sqlite3_value,
) -> c_int
where
    C: VTabCursor,
{
    let idx_name = cstr_from_ptr(idx_str);
    unsafe {
        let values = Values::from_raw_parts(argv, argc);
        cursor_error(
            cursor,
            catch_unwind(|| {
                let cr = cursor.cast::<C>();
                (*cr).filter(idx_num, idx_name, &mut Filters { values })
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}

unsafe extern "C" fn rust_next<C>(cursor: *mut sqlite3_vtab_cursor) -> c_int
where
    C: VTabCursor,
{
    unsafe {
        cursor_error(
            cursor,
            catch_unwind(|| {
                let cr = cursor.cast::<C>();
                (*cr).next()
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}

unsafe extern "C" fn rust_eof<C>(cursor: *mut sqlite3_vtab_cursor) -> c_int
where
    C: VTabCursor,
{
    unsafe {
        c_int::from(
            catch_unwind(|| {
                let cr = cursor.cast::<C>();
                (*cr).eof()
            })
            .unwrap_or(true),
        )
    }
}

unsafe extern "C" fn rust_column<C>(
    cursor: *mut sqlite3_vtab_cursor,
    ctx: *mut sqlite3_context,
    i: c_int,
) -> c_int
where
    C: VTabCursor,
{
    unsafe {
        result_error(
            ctx,
            catch_unwind(|| {
                let cr = cursor.cast::<C>();
                let mut ctxt = Context(ctx);
                (*cr).column(&mut ctxt, i)
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}

unsafe extern "C" fn rust_rowid<C>(
    cursor: *mut sqlite3_vtab_cursor,
    p_rowid: *mut ffi::sqlite3_int64,
) -> c_int
where
    C: VTabCursor,
{
    unsafe {
        match catch_unwind(|| {
            let cr = cursor.cast::<C>();
            (*cr).rowid()
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic))
        {
            Ok(rowid) => {
                *p_rowid = rowid;
                ffi::SQLITE_OK
            }
            err => cursor_error(cursor, err),
        }
    }
}

unsafe extern "C" fn rust_update<T>(
    vtab: *mut sqlite3_vtab,
    argc: c_int,
    argv: *mut *mut sqlite3_value,
    p_rowid: *mut ffi::sqlite3_int64,
) -> c_int
where
    T: UpdateVTab,
{
    assert!(argc >= 1);
    unsafe {
        let args = from_raw_parts_mut(argv, argc);
        let r = catch_unwind(|| {
            let vt = vtab.cast::<T>();
            if args.len() == 1 {
                (*vt).delete(ValueRef::from_value(args[0]))
            } else if ffi::sqlite3_value_type(args[0]) == ffi::SQLITE_NULL {
                // TODO Make the distinction between argv[1] == NULL and argv[1] != NULL ?
                let values = Values { args };
                match (*vt).insert(&Inserts { values }) {
                    Ok(rowid) => {
                        *p_rowid = rowid;
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            } else {
                let values = Values { args };
                (*vt).update(&Updates { values })
            }
        })
        .unwrap_or_else(|_| Err(Error::UnwindingPanic));
        vtab_error(vtab, r)
    }
}

unsafe extern "C" fn rust_begin<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: TransactionVTab,
{
    unsafe {
        vtab_error(
            vtab,
            catch_unwind(|| {
                let vt = vtab.cast::<T>();
                (*vt).begin()
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}
unsafe extern "C" fn rust_sync<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: TransactionVTab,
{
    unsafe {
        vtab_error(
            vtab,
            catch_unwind(|| {
                let vt = vtab.cast::<T>();
                (*vt).sync()
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}
unsafe extern "C" fn rust_commit<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: TransactionVTab,
{
    unsafe {
        vtab_error(
            vtab,
            catch_unwind(|| {
                let vt = vtab.cast::<T>();
                (*vt).commit()
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}
unsafe extern "C" fn rust_rollback<T>(vtab: *mut sqlite3_vtab) -> c_int
where
    T: TransactionVTab,
{
    unsafe {
        vtab_error(
            vtab,
            catch_unwind(|| {
                let vt = vtab.cast::<T>();
                (*vt).rollback()
            })
            .unwrap_or_else(|_| Err(Error::UnwindingPanic)),
        )
    }
}

unsafe extern "C" fn rust_savepoint<T>(vtab: *mut sqlite3_vtab, n: c_int) -> c_int
where
    T: SavepointVTab,
{
    unsafe {
        let result = catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).savepoint(n)
        })
        .unwrap_or(Err(Error::UnwindingPanic));
        vtab_error(vtab, result)
    }
}

unsafe extern "C" fn rust_release_savepoint<T>(vtab: *mut sqlite3_vtab, n: c_int) -> c_int
where
    T: SavepointVTab,
{
    unsafe {
        let result = catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).release(n)
        })
        .unwrap_or(Err(Error::UnwindingPanic));
        vtab_error(vtab, result)
    }
}

unsafe extern "C" fn rust_rollback_to<T>(vtab: *mut sqlite3_vtab, n: c_int) -> c_int
where
    T: SavepointVTab,
{
    unsafe {
        let result = catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).rollback_to(n)
        })
        .unwrap_or(Err(Error::UnwindingPanic));
        vtab_error(vtab, result)
    }
}

unsafe extern "C" fn rust_rename<T>(vtab: *mut sqlite3_vtab, new_name: *const c_char) -> c_int
where
    T: RenameVTab,
{
    unsafe {
        let result = catch_unwind(|| {
            let vt = vtab.cast::<T>();
            (*vt).rename(CStr::from_ptr(new_name).to_str()?)
        })
        .unwrap_or(Err(Error::UnwindingPanic));
        vtab_error(vtab, result)
    }
}

unsafe extern "C" fn rust_shadow_name<T>(suffix: *const c_char) -> c_int
where
    T: ShadowNameVTab,
{
    let suffix_str = match unsafe { CStr::from_ptr(suffix) }.to_str() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    catch_unwind(|| T::shadow_name(suffix_str)).unwrap_or(false) as c_int
}

#[cfg(feature = "modern_sqlite")]
unsafe extern "C" fn rust_integrity<T>(
    vtab: *mut sqlite3_vtab,
    schema: *const c_char,
    table: *const c_char,
    flags: c_int,
    pz_err: *mut *mut c_char,
) -> c_int
where
    T: IntegrityVTab,
{
    let result = catch_unwind(|| unsafe {
        let schema = CStr::from_ptr(schema).to_str()?;
        let table = CStr::from_ptr(table).to_str()?;
        (*vtab.cast::<T>()).integrity(schema, table, flags)
    })
    .unwrap_or(Err(Error::UnwindingPanic));
    match result {
        Ok(None) => ffi::SQLITE_OK,
        Ok(Some(msg)) => match alloc(ptr::null_mut(), &msg) {
            Ok(msg) => {
                unsafe { *pz_err = msg };
                ffi::SQLITE_OK
            }
            Err(_) => ffi::SQLITE_NOMEM,
        },
        Err(Error::SqliteFailure(err, _)) => err.extended_code.into(),
        Err(_) => ffi::SQLITE_ERROR,
    }
}

unsafe extern "C" fn rust_find_function<T>(
    vtab: *mut sqlite3_vtab,
    n_arg: c_int,
    z_name: *const c_char,
    px_func: *mut Option<
        unsafe extern "C" fn(
            ctx: *mut ffi::sqlite3_context,
            argc: c_int,
            argv: *mut *mut ffi::sqlite3_value,
        ),
    >,
    pp_arg: *mut *mut c_void,
) -> c_int
where
    T: FindFunctionVTab,
{
    let name = match unsafe { CStr::from_ptr(z_name) }.to_str() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    match catch_unwind(|| unsafe { (*vtab.cast::<T>()).find_function(n_arg, name) })
        .unwrap_or(FindFunctionResult::None)
    {
        FindFunctionResult::None => 0,
        FindFunctionResult::Overload { func, user_data } => {
            unsafe {
                *px_func = Some(func);
                *pp_arg = user_data;
            }
            1
        }
        FindFunctionResult::Indexable {
            func,
            user_data,
            function_idx,
        } => {
            unsafe {
                *px_func = Some(func);
                *pp_arg = user_data;
            }
            u8::from(IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_FUNCTION(
                function_idx,
            )) as c_int
        }
    }
}

/// Virtual table cursors can set an error message by assigning a string to
/// `zErrMsg`.
unsafe fn cursor_error<T>(cursor: *mut sqlite3_vtab_cursor, result: Result<T>) -> c_int {
    unsafe { vtab_error((*cursor).pVtab, result) }
}

/// Virtual tables can set an error message by assigning a string to
/// `zErrMsg`.
unsafe fn vtab_error<T>(vtab: *mut sqlite3_vtab, result: Result<T>) -> c_int {
    unsafe {
        match result {
            Ok(_) => ffi::SQLITE_OK,
            Err(Error::SqliteFailure(err, s)) => {
                if let Some(err_msg) = s {
                    set_err_msg(vtab, &err_msg);
                }
                err.extended_code.into()
            }
            Err(err) => {
                set_err_msg(vtab, &err.to_string());
                ffi::SQLITE_ERROR
            }
        }
    }
}

/// Virtual tables methods can set an error message by assigning a string to
/// `zErrMsg`.
#[cold]
unsafe fn set_err_msg(vtab: *mut sqlite3_vtab, err_msg: &str) {
    unsafe {
        if !(*vtab).zErrMsg.is_null() {
            sqlite3_free((*vtab).zErrMsg.cast::<c_void>());
        }
        (*vtab).zErrMsg = alloc(ptr::null_mut(), err_msg).unwrap_or_default();
    }
}

/// To raise an error, the `column` method should use this method to set the
/// error message and return the error code.
#[cold]
unsafe fn result_error<T>(ctx: *mut sqlite3_context, result: Result<T>) -> c_int {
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
                        ffi::sqlite3_result_error_code(ctx, code);
                        if let Some(s) = s {
                            ffi::sqlite3_result_error(
                                ctx,
                                s.as_ptr().cast::<c_char>(),
                                s.len().try_into().unwrap(),
                            );
                        }
                    }
                }
                err.extended_code.into()
            }
            Err(err) => {
                ffi::sqlite3_result_error_code(ctx, ffi::SQLITE_ERROR);
                let msg = err.to_string();
                ffi::sqlite3_result_error(
                    ctx,
                    msg.as_ptr().cast::<c_char>(),
                    msg.len().try_into().unwrap(),
                );
                ffi::SQLITE_ERROR
            }
        }
    }
}

#[cfg(feature = "array")]
pub mod array;
#[cfg(feature = "csvtab")]
pub mod csvtab;
#[cfg(feature = "series")]
pub mod series; // SQLite >= 3.9.0
#[cfg(all(test, not(miri)))]
mod vtablog;

#[cfg(test)]
mod test {
    use std::borrow::Cow;

    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    #[cfg(not(miri))]
    fn rollback_during_insert() -> crate::Result<()> {
        use super::*;
        use std::cell::Cell;

        #[repr(C)]
        struct Tab {
            base: VTabBase,
            db: *mut ffi::sqlite3,
            rolled_back: Cell<bool>,
        }

        // SQLite invokes this table only through its owning connection.
        unsafe impl Send for Tab {}

        unsafe impl VTab for Tab {
            type Aux = ();
            type Cursor<'a> = Cursor<'a>;

            fn connect(
                db: &mut VTabConnection,
                _: Option<&()>,
                _: &str,
                _: &str,
                _: &str,
                _: &[&str],
            ) -> Result<(Cow<'static, CStr>, Self)> {
                Ok((
                    Borrowed(c"CREATE TABLE x(value)"),
                    Self {
                        base: VTabBase::default(),
                        db: unsafe { db.handle() },
                        rolled_back: Cell::new(false),
                    },
                ))
            }

            fn best_index(&self, _: &mut IndexInfo) -> Result<bool> {
                Ok(true)
            }

            fn open(&self) -> Result<Cursor<'_>> {
                Ok(Cursor {
                    base: Default::default(),
                    table: self,
                    done: false,
                })
            }
        }

        impl CreateVTab for Tab {
            const KIND: VTabKind = VTabKind::Default;
        }

        impl UpdateVTab for Tab {
            fn delete(&self, _: ValueRef<'_>) -> Result<()> {
                unreachable!()
            }
            fn update(&self, _: &Updates<'_>) -> Result<()> {
                unreachable!()
            }

            fn insert(&self, _: &Inserts<'_>) -> Result<i64> {
                // Use a duplicate key to trigger rollback without filling a disk.
                // The connection stays alive for the duration of this callback.
                let db = unsafe { Connection::from_handle(self.db)? };
                let result = db.execute("INSERT OR ROLLBACK INTO backing VALUES (1)", []);
                assert!(self.rolled_back.get(), "expected nested xRollback");
                result.map(|_| 1)
            }
        }

        impl TransactionVTab for Tab {
            fn rollback(&self) -> Result<()> {
                self.rolled_back.set(true);
                Ok(())
            }
        }

        #[repr(C)]
        struct Cursor<'a> {
            base: sqlite3_vtab_cursor,
            table: &'a Tab,
            done: bool,
        }

        unsafe impl VTabCursor for Cursor<'_> {
            fn filter(&mut self, _: c_int, _: Option<&CStr>, _: &mut Filters<'_>) -> Result<()> {
                self.done = false;
                Ok(())
            }
            fn next(&mut self) -> Result<()> {
                self.done = true;
                Ok(())
            }
            fn eof(&self) -> bool {
                self.done
            }
            fn column(&self, ctx: &mut Context, _: c_int) -> Result<()> {
                ctx.set_result(self.table.rolled_back.get())
            }
            fn rowid(&self) -> Result<i64> {
                Ok(1)
            }
        }

        const MODULE: Module<Tab> = Module::new().with_update().with_transactions();
        let db = Connection::open_in_memory()?;
        db.create_module(c"reentrant", &MODULE, None)?;
        db.execute_batch(
            "CREATE TABLE backing(id INTEGER PRIMARY KEY);
                          INSERT INTO backing VALUES(1);
                          CREATE VIRTUAL TABLE t USING reentrant;
                          BEGIN;",
        )?;
        let mut stmt = db.prepare("SELECT value FROM t")?;
        let mut rows = stmt.query([])?;
        assert!(!rows.next()?.unwrap().get::<_, bool>(0)?);
        let err = db.execute("INSERT INTO t VALUES (1)", []).unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(ffi::ErrorCode::ConstraintViolation)
        );
        assert!(db.is_autocommit());
        Ok(())
    }

    #[test]
    fn test_dequote() {
        assert_eq!("", super::dequote(""));
        assert_eq!("'", super::dequote("'"));
        assert_eq!("\"", super::dequote("\""));

        assert_eq!("'\"", super::dequote("'\""));

        assert_eq!("", super::dequote("''"));
        assert_eq!("", super::dequote("\"\""));
        assert_eq!("", super::dequote("``"));
        assert_eq!("", super::dequote("[]"));

        assert_eq!("x", super::dequote("'x'"));
        assert_eq!("x", super::dequote("\"x\""));
        assert_eq!("x", super::dequote("x"));
        assert_eq!("x", super::dequote("`x`"));
        assert_eq!("x", super::dequote("[x]"));

        assert_eq!("x'", super::dequote("'x'''"));
        assert_eq!("x`", super::dequote("`x```"));

        assert_eq!("x'", super::dequote("'x''"));
        assert_eq!("x`", super::dequote("`x``"));
    }
    #[test]
    fn test_parse_boolean() {
        assert_eq!(None, super::parse_boolean(""));
        assert_eq!(Some(true), super::parse_boolean("1"));
        assert_eq!(Some(true), super::parse_boolean("yes"));
        assert_eq!(Some(true), super::parse_boolean("on"));
        assert_eq!(Some(true), super::parse_boolean("true"));
        assert_eq!(Some(false), super::parse_boolean("0"));
        assert_eq!(Some(false), super::parse_boolean("no"));
        assert_eq!(Some(false), super::parse_boolean("off"));
        assert_eq!(Some(false), super::parse_boolean("false"));
    }
    #[test]
    fn test_parse_parameters() {
        assert_eq!(
            Ok(("key", Cow::Borrowed("value"))),
            super::parameter("key='value'")
        );
        assert_eq!(
            Ok(("key", Cow::Borrowed("foo=bar"))),
            super::parameter("key='foo=bar'")
        );
    }

    #[cfg(all(feature = "functions", not(miri)))]
    #[test]
    fn test_values_get_subtype() -> crate::Result<()> {
        use std::ffi::{CStr, c_int, c_uint};
        use std::sync::atomic::{AtomicU32, Ordering};

        use crate::ffi;
        use crate::functions::{FunctionFlags, SqlFnArg, SubType};
        use crate::types::Value;
        use crate::vtab::{
            Context, CreateVTab, Filters, IndexConstraintOp, IndexInfo, Inserts, Module,
            UpdateVTab, Updates, VTab, VTabConnection, VTabCursor, VTabKind,
        };
        use crate::{Connection, Result};

        static FILTER_SUBTYPE: AtomicU32 = AtomicU32::new(0);
        static INSERT_SUBTYPE: AtomicU32 = AtomicU32::new(0);

        fn set_subtype(ctx: &mut crate::functions::Context<'_>) -> Result<(SqlFnArg, SubType)> {
            let value = ctx.get_arg(0);
            let sub_type = ctx.get::<c_uint>(1)?;
            Ok((value, Some(sub_type)))
        }

        #[repr(C)]
        struct SubTypeVTab {
            base: super::VTabBase,
        }
        unsafe impl Send for SubTypeVTab {}
        #[repr(C)]
        struct SubTypeVTabCursor {
            base: ffi::sqlite3_vtab_cursor,
        }

        unsafe impl VTab for SubTypeVTab {
            type Aux = ();
            type Cursor<'a> = SubTypeVTabCursor;

            fn connect(
                _db: &mut VTabConnection,
                _aux: Option<&Self::Aux>,
                _module_name: &str,
                _database_name: &str,
                _table_name: &str,
                _args: &[&str],
            ) -> Result<(Cow<'static, CStr>, Self)> {
                Ok((
                    Cow::Borrowed(c"CREATE TABLE x(value BLOB)"),
                    Self {
                        base: super::VTabBase::default(),
                    },
                ))
            }

            fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
                let mut argv_index = 1;
                let mut usable_constraints = Vec::new();
                for (i, constraint) in info.constraints().enumerate() {
                    if constraint.is_usable()
                        && constraint.operator() == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ
                    {
                        usable_constraints.push(i);
                    }
                }
                for i in usable_constraints {
                    let mut usage = info.constraint_usage(i);
                    usage.set_argv_index(argv_index);
                    usage.set_omit(true);
                    argv_index += 1;
                }
                info.set_estimated_cost(1.0);
                Ok(true)
            }

            fn open(&self) -> Result<Self::Cursor<'_>> {
                Ok(SubTypeVTabCursor {
                    base: ffi::sqlite3_vtab_cursor::default(),
                })
            }
        }

        impl CreateVTab for SubTypeVTab {
            const KIND: VTabKind = VTabKind::Default;
        }

        impl UpdateVTab for SubTypeVTab {
            fn delete(&self, _arg: crate::types::ValueRef<'_>) -> Result<()> {
                Ok(())
            }

            fn insert(&self, args: &Inserts<'_>) -> Result<i64> {
                // args[0]: old rowid (NULL for new rows)
                // args[1]: new rowid
                // args[2]: first column value
                INSERT_SUBTYPE.store(args.get_subtype(2), Ordering::SeqCst);
                Ok(0)
            }

            fn update(&self, _args: &Updates<'_>) -> Result<()> {
                Ok(())
            }
        }

        unsafe impl VTabCursor for SubTypeVTabCursor {
            fn filter(
                &mut self,
                _idx_num: c_int,
                _idx_str: Option<&CStr>,
                args: &mut Filters<'_>,
            ) -> Result<()> {
                FILTER_SUBTYPE.store(args.get_subtype(0), Ordering::SeqCst);
                Ok(())
            }

            fn next(&mut self) -> Result<()> {
                Ok(())
            }

            fn eof(&self) -> bool {
                true
            }

            fn column(&self, ctx: &mut Context, _i: c_int) -> Result<()> {
                ctx.set_result(Value::Null)
            }

            fn rowid(&self) -> Result<i64> {
                Ok(0)
            }
        }

        let db = Connection::open_in_memory()?;
        db.create_scalar_function(
            c"set_subtype",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_RESULT_SUBTYPE,
            set_subtype,
        )?;
        const MODULE: Module<SubTypeVTab> = Module::update_module();
        db.create_module(c"subtype_vtab", &MODULE, None)?;

        db.execute("CREATE VIRTUAL TABLE st USING subtype_vtab()", [])?;

        FILTER_SUBTYPE.store(0, Ordering::SeqCst);
        INSERT_SUBTYPE.store(0, Ordering::SeqCst);

        // Test filter callback can read subtype from scalar function result.
        let _: Result<String> = db.query_row(
            "SELECT value FROM st WHERE value = set_subtype('a', 223)",
            [],
            |row| row.get(0),
        );
        assert_eq!(FILTER_SUBTYPE.load(Ordering::SeqCst), 223);

        // Test insert callback can read subtype from scalar function result.
        // Use a BLOB literal as input so the value remains a BLOB when inserted.
        db.execute(
            "INSERT INTO st(rowid, value) VALUES (1, set_subtype(X'62', 225))",
            [],
        )?;
        assert_eq!(INSERT_SUBTYPE.load(Ordering::SeqCst), 225);

        Ok(())
    }
}
