//! Ensure Virtual tables can be declared outside `rusqlite` crate.
#[cfg(all(feature = "vtab", target_family = "wasm", target_os = "unknown"))]
use wasm_bindgen_test::wasm_bindgen_test as test;

#[cfg(feature = "vtab")]
#[test]
fn test_dummy_module() -> rusqlite::Result<()> {
    use rusqlite::vtab::{
        Context, Filters, IndexInfo, Module, VTab, VTabConnection, VTabCursor, sqlite3_vtab,
        sqlite3_vtab_cursor,
    };
    use rusqlite::{Connection, Result, version_number};
    use std::borrow::Cow;
    use std::ffi::CStr;
    use std::os::raw::c_int;

    const MODULE: Module<DummyTab> = Module::eponymous_only_module();

    #[repr(C)]
    struct DummyTab {
        /// Base class. Must be first
        base: sqlite3_vtab,
    }
    unsafe impl Send for DummyTab {}

    unsafe impl VTab for DummyTab {
        type Aux = ();
        type Cursor<'a> = DummyTabCursor;

        fn connect(
            _: &mut VTabConnection,
            aux: Option<&()>,
            _module_name: &str,
            _database_name: &str,
            _table_name: &str,
            _args: &[&str],
        ) -> Result<(Cow<'static, CStr>, Self)> {
            debug_assert_eq!(aux, None);
            let vtab = Self {
                base: sqlite3_vtab::default(),
            };
            Ok((Cow::Borrowed(c"CREATE TABLE x(value)"), vtab))
        }

        fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
            info.set_estimated_cost(1.);
            Ok(true)
        }

        fn open(&self) -> Result<DummyTabCursor> {
            Ok(DummyTabCursor::default())
        }
    }

    #[derive(Default)]
    #[repr(C)]
    struct DummyTabCursor {
        /// Base class. Must be first
        base: sqlite3_vtab_cursor,
        /// The rowid
        row_id: i64,
    }

    unsafe impl VTabCursor for DummyTabCursor {
        fn filter(
            &mut self,
            _idx_num: c_int,
            _idx_str: Option<&CStr>,
            _args: &mut Filters<'_>,
        ) -> Result<()> {
            self.row_id = 1;
            Ok(())
        }

        fn next(&mut self) -> Result<()> {
            self.row_id += 1;
            Ok(())
        }

        fn eof(&self) -> bool {
            self.row_id > 1
        }

        fn column(&self, ctx: &mut Context, _: c_int) -> Result<()> {
            ctx.set_result(self.row_id)
        }

        fn rowid(&self) -> Result<i64> {
            Ok(self.row_id)
        }
    }

    let db = Connection::open_in_memory()?;

    db.create_module::<DummyTab, _>(c"dummy", &MODULE, None)?;

    let version = version_number();
    if version < 3_009_000 {
        return Ok(());
    }

    let mut s = db.prepare("SELECT * FROM dummy()")?;

    let dummy = s.query_row([], |row| row.get::<_, i32>(0))?;
    assert_eq!(1, dummy);
    Ok(())
}

#[cfg(feature = "vtab")]
#[test]
fn test_column_error_code_and_message() -> rusqlite::Result<()> {
    use rusqlite::vtab::{
        Context, Filters, IndexInfo, Module, VTab, VTabConnection, VTabCursor, sqlite3_vtab,
        sqlite3_vtab_cursor,
    };
    use rusqlite::{Connection, Error, Result, ffi, version_number};
    use std::borrow::Cow;
    use std::ffi::CStr;
    use std::os::raw::c_int;

    const MODULE: Module<ErrorTab> = Module::eponymous_only_module();

    #[repr(C)]
    struct ErrorTab {
        /// Base class. Must be first
        base: sqlite3_vtab,
    }
    unsafe impl Send for ErrorTab {}

    unsafe impl VTab for ErrorTab {
        type Aux = ();
        type Cursor<'a> = ErrorTabCursor;

        fn connect(
            _: &mut VTabConnection,
            _aux: Option<&()>,
            _module_name: &str,
            _database_name: &str,
            _table_name: &str,
            _args: &[&str],
        ) -> Result<(Cow<'static, CStr>, Self)> {
            let vtab = Self {
                base: sqlite3_vtab::default(),
            };
            Ok((Cow::Borrowed(c"CREATE TABLE x(value)"), vtab))
        }

        fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
            info.set_estimated_cost(1.);
            Ok(true)
        }

        fn open(&self) -> Result<ErrorTabCursor> {
            Ok(ErrorTabCursor::default())
        }
    }

    #[derive(Default)]
    #[repr(C)]
    struct ErrorTabCursor {
        /// Base class. Must be first
        base: sqlite3_vtab_cursor,
    }

    unsafe impl VTabCursor for ErrorTabCursor {
        fn filter(
            &mut self,
            _idx_num: c_int,
            _idx_str: Option<&CStr>,
            _args: &mut Filters<'_>,
        ) -> Result<()> {
            Ok(())
        }

        fn next(&mut self) -> Result<()> {
            Ok(())
        }

        fn eof(&self) -> bool {
            false
        }

        fn column(&self, _ctx: &mut Context, _: c_int) -> Result<()> {
            Err(Error::SqliteFailure(
                ffi::Error::new(ffi::SQLITE_BUSY_SNAPSHOT),
                Some("try again".to_owned()),
            ))
        }

        fn rowid(&self) -> Result<i64> {
            Ok(1)
        }
    }

    let db = Connection::open_in_memory()?;
    db.create_module::<ErrorTab, _>(c"error_tab", &MODULE, None)?;
    if version_number() < 3_009_000 {
        return Ok(());
    }

    let e = db
        .query_row("SELECT value FROM error_tab", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_err();
    let Error::SqliteFailure(err, Some(msg)) = e else {
        panic!("unexpected error: {e:?}");
    };
    assert_eq!(ffi::Error::new(ffi::SQLITE_BUSY_SNAPSHOT), err);
    assert_eq!("try again", msg);
    Ok(())
}
