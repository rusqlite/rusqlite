//! Array Virtual Table.
//!
//! Note: `rarray`, not `carray` is the name of the table valued function we
//! define.
//!
//! Port of [carray](https://sqlite.org/src/file/ext/misc/carray.c)
//! C extension: `https://www.sqlite.org/carray.html`
//!
//! # Example
//!
//! ```rust,no_run
//! # use rusqlite::{types::Value, Connection, Result, vtab::array::Array};
//! # use std::rc::Rc;
//! fn example(db: &Connection) -> Result<()> {
//!     // Note: This should be done once (usually when opening the DB).
//!     rusqlite::vtab::array::load_module::<i64, _>(&db, c"iarray")?;
//!     let v = vec![1i64, 2, 3, 4];
//!     let values = Array(Rc::new(v));
//!     let mut stmt = db.prepare("SELECT value from iarray(?1);")?;
//!     let rows = stmt.query_map([values], |row| row.get::<_, i64>(0))?;
//!     for value in rows {
//!         println!("{}", value?);
//!     }
//!     Ok(())
//! }
//! ```

use std::borrow::Cow;
use std::ffi::{CStr, c_int};
use std::marker::PhantomData;
use std::panic::RefUnwindSafe;
use std::rc::Rc;

use crate::types::{Assign, ToSql};
use crate::vtab::{
    Context, Filters, IndexConstraintOp, IndexInfo, Module, VTab, VTabConnection, VTabCursor,
};
use crate::{Connection, Error, Name, Result, ffi};

// http://sqlite.org/bindptr.html

const ARRAY_TYPE: &CStr = c"rarray";

/// Array parameter / pointer
pub struct Array<T: 'static + ToSql + RefUnwindSafe>(pub Rc<Vec<T>>);

impl<T: ToSql + RefUnwindSafe> ToSql for Array<T> {
    fn to_sql(&self, _: Assign) -> Result<()> {
        Err(Error::PointerMustBePassedByValue)
    }

    #[inline]
    fn into_sql(self, a: Assign) -> Result<()> {
        (self.0, ARRAY_TYPE).into_sql(a)
    }
}

/// Register the "rarray" module.
pub fn load_module<T: 'static + ToSql + RefUnwindSafe, M: Name>(
    conn: &Connection,
    module_name: M,
) -> Result<()> {
    let module: Module<ArrayTab<T>> = Module::eponymous_only_module();
    conn.create_dyn_module(module_name, module)
}

// Column numbers
// const CARRAY_COLUMN_VALUE : c_int = 0;
const CARRAY_COLUMN_POINTER: c_int = 1;

/// An instance of the Array virtual table
#[repr(C)]
struct ArrayTab<T: 'static + ToSql> {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab,
    phantom_data: PhantomData<T>,
}
unsafe impl<T: 'static + ToSql> Send for ArrayTab<T> {}

unsafe impl<T: 'static + ToSql + RefUnwindSafe> VTab for ArrayTab<T> {
    type Aux = Module<ArrayTab<T>>;
    type Cursor<'a>
        = ArrayTabCursor<'a, T>
    where
        Self: 'a;

    fn connect(
        _: &mut VTabConnection,
        aux: Option<&Self::Aux>,
        _module_name: &str,
        _database_name: &str,
        _table_name: &str,
        args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)> {
        debug_assert!(aux.is_some());
        debug_assert_eq!(args.len(), 0);
        let vtab = Self {
            base: ffi::sqlite3_vtab::default(),
            phantom_data: PhantomData,
        };
        Ok((Cow::Borrowed(c"CREATE TABLE x(value,pointer hidden)"), vtab))
    }

    fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
        // Index of the pointer= constraint
        let mut ptr_idx = false;
        for (constraint, mut constraint_usage) in info.constraints_and_usages() {
            if !constraint.is_usable() {
                continue;
            }
            if constraint.operator() != IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                continue;
            }
            if let CARRAY_COLUMN_POINTER = constraint.column() {
                ptr_idx = true;
                constraint_usage.set_argv_index(1);
                constraint_usage.set_omit(true);
            }
        }
        if ptr_idx {
            info.set_estimated_cost(1_f64);
            info.set_estimated_rows(100);
            info.set_idx_num(1);
        } else {
            info.set_estimated_cost(2_147_483_647_f64);
            info.set_estimated_rows(2_147_483_647);
            info.set_idx_num(0);
        }
        // If sqlite wants ORDER BY rowid, tell it we've already done that, so
        // it doesn't sort.
        if info.num_of_order_by() == 1
            && let Some(o) = info.order_bys().next()
            && o.column() == -1
            && !o.is_order_by_desc()
        {
            info.set_order_by_consumed(true);
        }
        Ok(true)
    }

    fn open(&self) -> Result<ArrayTabCursor<'_, T>> {
        Ok(ArrayTabCursor {
            base: ffi::sqlite3_vtab_cursor::default(),
            row_id: 0,
            ptr: None,
        })
    }
}

/// A cursor for the Array virtual table
#[derive(Default)]
#[repr(C)]
struct ArrayTabCursor<'vtab, T: ToSql> {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab_cursor,
    /// The rowid
    row_id: i64,
    /// Pointer to the array of values ("pointer")
    ptr: Option<&'vtab Vec<T>>,
}

impl<T: ToSql> ArrayTabCursor<'_, T> {
    fn len(&self) -> i64 {
        match self.ptr {
            Some(a) => a.len() as i64,
            _ => 0,
        }
    }
}
unsafe impl<T: 'static + ToSql> VTabCursor for ArrayTabCursor<'_, T> {
    fn filter(
        &mut self,
        idx_num: c_int,
        _idx_str: Option<&CStr>,
        args: &mut Filters<'_>,
    ) -> Result<()> {
        if idx_num > 0 {
            self.ptr = unsafe { args.get_pointer(0, ARRAY_TYPE) };
        } else {
            self.ptr = None;
        }
        self.row_id = 1;
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        self.row_id += 1;
        Ok(())
    }

    fn eof(&self) -> bool {
        self.row_id > self.len()
    }

    fn column(&self, ctx: &mut Context, i: c_int) -> Result<()> {
        match i {
            CARRAY_COLUMN_POINTER => Ok(()),
            _ => {
                if let Some(array) = self.ptr {
                    let value = &array[(self.row_id - 1) as usize];
                    ctx.set_result(value)
                } else {
                    Ok(())
                }
            }
        }
    }

    fn rowid(&self) -> Result<i64> {
        Ok(self.row_id)
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    use std::rc::Rc;

    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::vtab::array;
    use crate::vtab::array::Array;
    use crate::{Connection, Result};

    #[test]
    fn test_array_module() -> Result<()> {
        let db = Connection::open_in_memory()?;
        array::load_module::<i64, _>(&db, c"rarray")?;

        let v = vec![1i64, 2, 3, 4];
        let ptr = Array(Rc::new(v));
        {
            let mut stmt = db.prepare("SELECT value from rarray(?1);")?;

            let rows = stmt.query_map([ptr], |row| row.get::<_, i64>(0))?;
            let mut count = 0;
            for (i, value) in rows.enumerate() {
                assert_eq!(i as i64, value? - 1);
                count += 1;
            }
            assert_eq!(4, count);
        }
        Ok(())
    }
}
