//! Configure database connections

use std::ffi::c_int;

use crate::error::check;
use crate::ffi;
use crate::{Connection, Result};

/// Database Connection Configuration Options
/// See [Database Connection Configuration Options](https://sqlite.org/c3ref/c_dbconfig_enable_fkey.html) for details.
///
/// `SQLITE_DBCONFIG_LOOKASIDE` takes a size and a count rather than a boolean:
/// see [`Connection::configure_lookaside`].
#[repr(i32)]
#[derive(Copy, Clone, Debug)]
#[expect(non_camel_case_types)]
#[non_exhaustive]
pub enum DbConfig {
    //SQLITE_DBCONFIG_MAINDBNAME = 1000, /* const char* */
    //SQLITE_DBCONFIG_LOOKASIDE = 1001,  /* void* int int */
    /// Enable or disable the enforcement of foreign key constraints.
    SQLITE_DBCONFIG_ENABLE_FKEY = ffi::SQLITE_DBCONFIG_ENABLE_FKEY,
    /// Enable or disable triggers.
    SQLITE_DBCONFIG_ENABLE_TRIGGER = ffi::SQLITE_DBCONFIG_ENABLE_TRIGGER,
    /// Enable or disable the `fts3_tokenizer()` function which is part of the
    /// FTS3 full-text search engine extension.
    SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER = ffi::SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER, // 3.12.0
    //SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION = 1005,
    /// In WAL mode, enable or disable the checkpoint operation before closing
    /// the connection.
    SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE = 1006, // 3.16.2
    /// Activates or deactivates the query planner stability guarantee (QPSG).
    SQLITE_DBCONFIG_ENABLE_QPSG = 1007, // 3.20.0
    /// Includes or excludes output for any operations performed by trigger
    /// programs from the output of EXPLAIN QUERY PLAN commands.
    SQLITE_DBCONFIG_TRIGGER_EQP = 1008, // 3.22.0
    /// Activates or deactivates the "reset" flag for a database connection.
    /// Run VACUUM with this flag set to reset the database.
    SQLITE_DBCONFIG_RESET_DATABASE = 1009, // 3.24.0
    /// Activates or deactivates the "defensive" flag for a database connection.
    SQLITE_DBCONFIG_DEFENSIVE = 1010, // 3.26.0
    /// Activates or deactivates the `writable_schema` flag.
    SQLITE_DBCONFIG_WRITABLE_SCHEMA = 1011, // 3.28.0
    /// Activates or deactivates the legacy behavior of the ALTER TABLE RENAME
    /// command.
    SQLITE_DBCONFIG_LEGACY_ALTER_TABLE = 1012, // 3.29
    /// Activates or deactivates the legacy double-quoted string literal
    /// misfeature for DML statements only.
    SQLITE_DBCONFIG_DQS_DML = 1013, // 3.29.0
    /// Activates or deactivates the legacy double-quoted string literal
    /// misfeature for DDL statements.
    SQLITE_DBCONFIG_DQS_DDL = 1014, // 3.29.0
    /// Enable or disable views.
    SQLITE_DBCONFIG_ENABLE_VIEW = 1015, // 3.30.0
    /// Activates or deactivates the legacy file format flag.
    SQLITE_DBCONFIG_LEGACY_FILE_FORMAT = 1016, // 3.31.0
    /// Tells SQLite to assume that database schemas (the contents of the
    /// `sqlite_master` tables) are untainted by malicious content.
    SQLITE_DBCONFIG_TRUSTED_SCHEMA = 1017, // 3.31.0
    /// Sets or clears a flag that enables collection of the
    /// `sqlite3_stmt_scanstatus_v2()` statistics
    SQLITE_DBCONFIG_STMT_SCANSTATUS = 1018, // 3.42.0
    /// Changes the default order in which tables and indexes are scanned
    SQLITE_DBCONFIG_REVERSE_SCANORDER = 1019, // 3.42.0
    /// Enables or disables the ability of the ATTACH DATABASE SQL command
    /// to create a new database file if the database filed named in the ATTACH command does not already exist.
    #[cfg(feature = "modern_sqlite")]
    SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE = 1020, // 3.49.0
    /// Enables or disables the ability of the ATTACH DATABASE SQL command to open a database for writing.
    #[cfg(feature = "modern_sqlite")]
    SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE = 1021, // 3.49.0
    /// Enables or disables the ability to include comments in SQL text.
    #[cfg(feature = "modern_sqlite")]
    SQLITE_DBCONFIG_ENABLE_COMMENTS = 1022, // 3.49.0
    // Determines the number of significant digits that SQLite will attempt to preserve
    // when converting floating point numbers (IEEE 754 "doubles") into text.
    //#[cfg(feature = "modern_sqlite")]
    //SQLITE_DBCONFIG_FP_DIGITS = 1023, // 3.53.0
    /// Enables or disables tracing of the bytecode engine.
    #[cfg(feature = "modern_sqlite")]
    SQLITE_DBCONFIG_VDBE_TRACE = 1024, // 3.55.0
}

impl Connection {
    /// Returns the current value of a `config`.
    ///
    /// - `SQLITE_DBCONFIG_ENABLE_FKEY`: return `false` or `true` to indicate
    ///   whether FK enforcement is off or on
    /// - `SQLITE_DBCONFIG_ENABLE_TRIGGER`: return `false` or `true` to indicate
    ///   whether triggers are disabled or enabled
    /// - `SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER`: return `false` or `true` to
    ///   indicate whether `fts3_tokenizer` are disabled or enabled
    /// - `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE`: return `false` to indicate
    ///   checkpoints-on-close are not disabled or `true` if they are
    /// - `SQLITE_DBCONFIG_ENABLE_QPSG`: return `false` or `true` to indicate
    ///   whether the QPSG is disabled or enabled
    /// - `SQLITE_DBCONFIG_TRIGGER_EQP`: return `false` to indicate
    ///   output-for-trigger are not disabled or `true` if it is
    #[inline]
    pub fn db_config(&self, config: DbConfig) -> Result<bool> {
        let c = self.db.borrow();
        unsafe {
            let mut val = 0;
            check(ffi::sqlite3_db_config(
                c.db(),
                config as c_int,
                -1,
                &mut val,
            ))?;
            Ok(val != 0)
        }
    }

    /// Make configuration changes to a database connection
    ///
    /// - `SQLITE_DBCONFIG_ENABLE_FKEY`: `false` to disable FK enforcement,
    ///   `true` to enable FK enforcement
    /// - `SQLITE_DBCONFIG_ENABLE_TRIGGER`: `false` to disable triggers, `true`
    ///   to enable triggers
    /// - `SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER`: `false` to disable
    ///   `fts3_tokenizer()`, `true` to enable `fts3_tokenizer()`
    /// - `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE`: `false` (the default) to enable
    ///   checkpoints-on-close, `true` to disable them
    /// - `SQLITE_DBCONFIG_ENABLE_QPSG`: `false` to disable the QPSG, `true` to
    ///   enable QPSG
    /// - `SQLITE_DBCONFIG_TRIGGER_EQP`: `false` to disable output for trigger
    ///   programs, `true` to enable it
    #[inline]
    pub fn set_db_config(&self, config: DbConfig, new_val: bool) -> Result<bool> {
        let c = self.db.borrow_mut();
        unsafe {
            let mut val = 0;
            check(ffi::sqlite3_db_config(
                c.db(),
                config as c_int,
                c_int::from(new_val),
                &mut val,
            ))?;
            Ok(val != 0)
        }
    }

    /// Configures the [lookaside memory allocator](https://sqlite.org/malloc.html#lookaside)
    /// of this connection: `num_slots` slots of `slot_size` bytes each.
    ///
    /// This calls `sqlite3_db_config(db, SQLITE_DBCONFIG_LOOKASIDE, NULL, slot_size, num_slots)`:
    /// the buffer is always NULL, so SQLite allocates and frees the lookaside
    /// memory itself.
    ///
    /// - `slot_size` is rounded down to a multiple of 8 and reduced to at most
    ///   65528; `num_slots` is reduced so that the buffer does not exceed
    ///   2,147,418,112 bytes, as SQLite 3.50.0 and later do themselves.
    /// - A `slot_size` or a `num_slots` of zero disables lookaside.
    /// - If SQLite cannot allocate the buffer, lookaside is silently disabled.
    /// - Since SQLite 3.31.0 the buffer is shared between slots of `slot_size`
    ///   bytes and smaller 128-byte slots, so the number of slots can differ
    ///   from `num_slots`.
    ///
    /// The default configuration is a compile-time option of SQLite
    /// (`SQLITE_DEFAULT_LOOKASIDE`, 40 slots of 1200 bytes in current releases)
    /// which `SQLITE_CONFIG_LOOKASIDE` can override for the whole process
    /// before SQLite is initialized.
    ///
    /// See [`SQLITE_DBCONFIG_LOOKASIDE`](https://sqlite.org/c3ref/c_dbconfig_defensive.html#sqlitedbconfiglookaside).
    ///
    /// # Errors
    ///
    /// Will return `Err` with `SQLITE_BUSY`, leaving the configuration
    /// unchanged, if lookaside memory is in use on this connection, as it
    /// usually is while a statement prepared on it is alive. Call this right
    /// after opening the connection.
    #[cfg(not(feature = "loadable_extension"))]
    #[inline]
    pub fn configure_lookaside(&self, slot_size: usize, num_slots: usize) -> Result<()> {
        // Bound the values as SQLite 3.50.0 and later do: before 3.49.1,
        // SQLite multiplies them as `int`s, which large values overflow.
        let slot_size = slot_size.min(65528) & !7;
        let num_slots = num_slots.min(0x7fff_0000 / slot_size.max(1));
        let c = self.db.borrow_mut();
        // SAFETY: SQLITE_DBCONFIG_LOOKASIDE takes a `void*` and two `int`s,
        // as passed here. With a null buffer SQLite allocates and frees the
        // lookaside memory itself, and both values were bounded to fit an `int`.
        check(unsafe {
            ffi::sqlite3_db_config(
                c.db(),
                ffi::SQLITE_DBCONFIG_LOOKASIDE,
                std::ptr::null_mut::<std::ffi::c_void>(),
                slot_size as c_int,
                num_slots as c_int,
            )
        })
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use super::DbConfig;
    use crate::{Connection, ErrorCode, Result};

    #[test]
    fn test_db_config() -> Result<()> {
        let db = Connection::open_in_memory()?;

        let opposite = !db.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY)?;
        assert_eq!(
            db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, opposite),
            Ok(opposite)
        );
        assert_eq!(
            db.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY),
            Ok(opposite)
        );

        let opposite = !db.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER)?;
        assert_eq!(
            db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, opposite),
            Ok(opposite)
        );
        assert_eq!(
            db.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER),
            Ok(opposite)
        );
        Ok(())
    }

    #[test]
    fn test_configure_lookaside() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.configure_lookaside(512, 64)?;
        db.execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES (42);")?;
        assert_eq!(db.query_row("SELECT x FROM t", [], |r| r.get(0)), Ok(42));

        // Every statement has been finalized, so the configuration can
        // change again: a zero size or a zero count disables lookaside.
        db.configure_lookaside(0, 0)?;
        assert_eq!(db.query_row("SELECT x FROM t", [], |r| r.get(0)), Ok(42));
        db.configure_lookaside(usize::MAX, 0)?;
        db.configure_lookaside(0, usize::MAX)?;
        assert_eq!(db.query_row("SELECT x FROM t", [], |r| r.get(0)), Ok(42));
        Ok(())
    }

    #[test]
    fn test_configure_lookaside_busy() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.configure_lookaside(512, 64)?;
        let stmt = db.prepare("SELECT 1")?;
        let err = db.configure_lookaside(256, 32).unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        drop(stmt);
        db.configure_lookaside(256, 32)?;

        // Disabled lookaside holds no memory, so a live statement does not
        // prevent a change.
        db.configure_lookaside(0, 0)?;
        let mut stmt = db.prepare("SELECT 1")?;
        db.configure_lookaside(256, 32)?;
        assert_eq!(stmt.query_row([], |r| r.get(0)), Ok(1));
        Ok(())
    }
}
