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
//! # use rusqlite::{types::Value, Connection, Result, params};
//! # use std::rc::Rc;
//! fn example(db: &Connection) -> Result<()> {
//!     // Note: This should be done once (usually when opening the DB).
//!     rusqlite::vtab::array::load_module(&db)?;
//!     let v = [1i64, 2, 3, 4];
//!     // Note: A `Rc<Vec<Value>>` or a `Rc<Vec<i64>>` must be used as the parameter.
//!     let values = Rc::new(v.iter().copied().map(Value::from).collect::<Vec<Value>>());
//!     let mut stmt = db.prepare("SELECT value from rarray(?1);")?;
//!     let rows = stmt.query_map([values], |row| row.get::<_, i64>(0))?;
//!     for value in rows {
//!         println!("{}", value?);
//!     }
//!     // No conversion to `Value` is needed for integers.
//!     let ids = Rc::new(v.to_vec());
//!     let rows = stmt.query_map([ids], |row| row.get::<_, i64>(0))?;
//!     for value in rows {
//!         println!("{}", value?);
//!     }
//!     Ok(())
//! }
//! ```

use std::borrow::Cow;
use std::ffi::{CStr, c_int};
use std::marker::PhantomData;
use std::rc::Rc;

use crate::ffi;
use crate::types::{ToSql, ToSqlOutput, Value};
use crate::vtab::{
    Context, Filters, IndexConstraintOp, IndexInfo, Module, VTab, VTabConnection, VTabCursor,
};
use crate::{Connection, Result};

// http://sqlite.org/bindptr.html

const ARRAY_TYPE: &CStr = c"rarray";
const INT_ARRAY_TYPE: &CStr = c"rarray_i64";
const MODULE_NAME: &CStr = ARRAY_TYPE;

/// Array parameter / pointer
pub type Array = Rc<Vec<Value>>;

impl ToSql for Array {
    #[inline]
    fn to_sql(&self) -> Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from_rc(self.clone(), ARRAY_TYPE))
    }
}

/// Array of integers parameter / pointer: avoids converting to `Vec<Value>`.
pub type IntArray = Rc<Vec<i64>>;

impl ToSql for IntArray {
    #[inline]
    fn to_sql(&self) -> Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from_rc(self.clone(), INT_ARRAY_TYPE))
    }
}

/// Register the "rarray" module.
pub fn load_module(conn: &Connection) -> Result<()> {
    const MODULE: Module<ArrayTab> = Module::eponymous_only_module();
    let aux: Option<()> = None;
    conn.create_module(MODULE_NAME, &MODULE, aux)
}

// Column numbers
// const CARRAY_COLUMN_VALUE : c_int = 0;
const CARRAY_COLUMN_POINTER: c_int = 1;

/// An instance of the Array virtual table
#[repr(C)]
struct ArrayTab<'vtab> {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab,
    phantom: PhantomData<&'vtab VTabConnection>,
}
unsafe impl Send for ArrayTab<'_> {}

unsafe impl<'vtab> VTab for ArrayTab<'vtab> {
    type Aux = ();
    type Cursor = ArrayTabCursor<'vtab>;

    fn connect(
        _: &mut VTabConnection,
        aux: Option<&()>,
        module_name: &str,
        _database_name: &str,
        table_name: &str,
        args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)> {
        debug_assert_eq!(aux, None);
        debug_assert_eq!(Ok(module_name), MODULE_NAME.to_str());
        debug_assert_eq!(Ok(table_name), MODULE_NAME.to_str());
        debug_assert_eq!(args.len(), 0);
        let vtab = Self {
            base: ffi::sqlite3_vtab::default(),
            phantom: PhantomData,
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
        // If sqlite wants ORDER BY rowid, tell it we've already done that, so it doesn't sort.
        if info.num_of_order_by() == 1
            && let Some(o) = info.order_bys().next()
            && o.column() == -1
            && !o.is_order_by_desc()
        {
            info.set_order_by_consumed(true);
        }
        Ok(true)
    }

    fn open(&mut self) -> Result<ArrayTabCursor<'vtab>> {
        Ok(ArrayTabCursor::default())
    }
}

/// A cursor for the Array virtual table
#[derive(Default)]
#[repr(C)]
struct ArrayTabCursor<'vtab> {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab_cursor,
    /// The rowid
    row_id: i64,
    /// Pointer to the array of values ("pointer")
    ptr: Option<ArrayRef<'vtab>>,
}

/// The kinds of array that can be bound as "pointer"
#[derive(Clone, Copy)]
enum ArrayRef<'a> {
    Values(&'a Vec<Value>),
    Ints(&'a Vec<i64>),
}

impl ArrayTabCursor<'_> {
    fn len(&self) -> i64 {
        match self.ptr {
            Some(ArrayRef::Values(a)) => a.len() as i64,
            Some(ArrayRef::Ints(a)) => a.len() as i64,
            None => 0,
        }
    }
}
unsafe impl VTabCursor for ArrayTabCursor<'_> {
    fn filter(
        &mut self,
        idx_num: c_int,
        _idx_str: Option<&CStr>,
        args: &Filters<'_>,
    ) -> Result<()> {
        if idx_num > 0 {
            // sqlite3_value_pointer returns NULL when the pointer type differs
            self.ptr = unsafe { args.get_pointer(0, ARRAY_TYPE) }
                .map(ArrayRef::Values)
                .or_else(|| unsafe { args.get_pointer(0, INT_ARRAY_TYPE) }.map(ArrayRef::Ints));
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
                let idx = (self.row_id - 1) as usize;
                match self.ptr {
                    Some(ArrayRef::Values(array)) => ctx.set_result(&array[idx]),
                    Some(ArrayRef::Ints(array)) => ctx.set_result(array[idx]),
                    None => Ok(()),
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
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::types::Value;
    use crate::vtab::array;
    use crate::{Connection, Result};
    use std::rc::Rc;

    #[test]
    fn test_array_module() -> Result<()> {
        let db = Connection::open_in_memory()?;
        array::load_module(&db)?;

        let v = vec![1i64, 2, 3, 4];
        let values: Vec<Value> = v.into_iter().map(Value::from).collect();
        let ptr = Rc::new(values);
        {
            let mut stmt = db.prepare("SELECT value from rarray(?1);")?;

            let rows = stmt.query_map([&ptr], |row| row.get::<_, i64>(0))?;
            assert_eq!(2, Rc::strong_count(&ptr));
            let mut count = 0;
            for (i, value) in rows.enumerate() {
                assert_eq!(i as i64, value? - 1);
                count += 1;
            }
            assert_eq!(4, count);
        }
        assert_eq!(1, Rc::strong_count(&ptr));
        Ok(())
    }

    #[test]
    fn test_int_array_module() -> Result<()> {
        let db = Connection::open_in_memory()?;
        array::load_module(&db)?;

        let ptr: array::IntArray = Rc::new(vec![3i64, 1, 4, 1, 5]);
        {
            let mut stmt = db.prepare("SELECT value from rarray(?1);")?;
            let rows = stmt.query_map([&ptr], |row| row.get::<_, i64>(0))?;
            assert_eq!(2, Rc::strong_count(&ptr));
            let got = rows.collect::<Result<Vec<_>>>()?;
            assert_eq!(vec![3, 1, 4, 1, 5], got);
        }
        assert_eq!(1, Rc::strong_count(&ptr));

        db.execute_batch(
            "CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1),(2),(3),(4),(5);",
        )?;
        let n: i64 = db.query_row(
            "SELECT count(*) FROM t WHERE id IN rarray(?1)",
            [&ptr],
            |r| r.get(0),
        )?;
        assert_eq!(4, n);

        let empty: array::IntArray = Rc::new(vec![]);
        let n: i64 = db.query_row("SELECT count(*) FROM rarray(?1)", [&empty], |r| r.get(0))?;
        assert_eq!(0, n);
        Ok(())
    }
}
