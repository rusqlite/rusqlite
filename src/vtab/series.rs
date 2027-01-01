//! Generate series virtual table.
//!
//! Port of C [generate series
//! "function"](https://sqlite.org/src/file/ext/misc/series.c):
//! `https://www.sqlite.org/series.html`
use std::borrow::Cow;
use std::ffi::{CStr, c_int};

use crate::types::{FromSql, RawValue, Type};
use crate::vtab::{
    Context, Filters, IndexConstraintOp, IndexFlags, IndexInfo, Module, VTab, VTabConfig,
    VTabConnection, VTabCursor,
};
use crate::{Connection, Error, Result, ffi};

const MODULE_NAME: &CStr = c"generate_series";

/// Register the `generate_series` module.
pub fn load_module(conn: &Connection) -> Result<()> {
    const MODULE: Module<SeriesTab> = Module::eponymous_only_module();
    let aux: Option<()> = None;
    conn.create_module(MODULE_NAME, &MODULE, aux)
}

// Column numbers
const SERIES_COLUMN_ROWID: c_int = -1;
const SERIES_COLUMN_VALUE: c_int = 0;
const SERIES_COLUMN_START: c_int = 1;
const SERIES_COLUMN_STOP: c_int = 2;
const SERIES_COLUMN_STEP: c_int = 3;

bitflags::bitflags! {
    #[derive(Clone, Copy)]
    #[repr(C)]
    struct QueryPlanFlags: c_int {
        // start = $num  -- constraint exists
        const START = 0x0001;
        // stop = $num   -- constraint exists
        const STOP  = 0x0002;
        // step = $num   -- constraint exists
        const STEP  = 0x0004;
        // output is in descending order
        const DESC  = 0x0008;
        // output is in ascending order
        const ASC  = 0x0010;
        // LIMIT $num
        const LIMIT  = 0x0020;
        // OFFSET $num
        const OFFSET  = 0x0040;
        // value = $num
        const EQ  = 0x0080;
        // value >= $num
        const GE  = 0x0100;
        // value > $num
        const GT  = 0x0200;
        // value <= $num
        const LE  = 0x1000;
        // value < $num
        const LT  = 0x2000;
        // Both start and stop
        const BOTH  = QueryPlanFlags::START.bits() | QueryPlanFlags::STOP.bits();
    }
}

/// An instance of the Series virtual table
#[repr(C)]
struct SeriesTab {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab,
}
unsafe impl Send for SeriesTab {}

unsafe impl VTab for SeriesTab {
    type Aux = ();
    type Cursor<'a> = SeriesTabCursor;

    fn connect(
        db: &mut VTabConnection,
        aux: Option<&()>,
        module_name: &str,
        _database_name: &str,
        table_name: &str,
        _args: &[&str],
    ) -> Result<(Cow<'static, CStr>, Self)> {
        debug_assert_eq!(aux, None);
        debug_assert_eq!(Ok(module_name), MODULE_NAME.to_str());
        debug_assert_eq!(Ok(table_name), MODULE_NAME.to_str());
        let vtab = Self {
            base: ffi::sqlite3_vtab::default(),
        };
        db.config(VTabConfig::Innocuous)?;
        Ok((
            Cow::Borrowed(c"CREATE TABLE x(value,start hidden,stop hidden,step hidden)"),
            vtab,
        ))
    }

    fn best_index(&self, info: &mut IndexInfo) -> Result<bool> {
        // The query plan bitmask
        let mut idx_num = QueryPlanFlags::empty();
        // EQ constraint seen on the START column
        let mut start_seen = false;
        // Mask of unusable constraints
        let mut unusable_mask = QueryPlanFlags::empty();
        // Constraints
        let mut a_idx: [Option<usize>; 7] = [
            None, // 0: start
            None, // 1: stop
            None, // 2: step
            None, // 3: LIMIT
            None, // 4: OFFSET
            None, // 5: value=, value>=, and value>
            None, // 6: value<= and value<
        ];
        for (i, constraint) in info.constraints().enumerate() {
            let op = constraint.operator();
            if matches!(
                op,
                IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIMIT
                    | IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_OFFSET
            ) {
                if !constraint.is_usable() {
                    // do nothing
                } else if op == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIMIT {
                    a_idx[3] = Some(i);
                    idx_num |= QueryPlanFlags::LIMIT;
                } else if op == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_OFFSET {
                    a_idx[4] = Some(i);
                    idx_num |= QueryPlanFlags::OFFSET;
                }
                continue;
            }
            let column = constraint.column();
            if column < SERIES_COLUMN_START {
                if matches!(column, SERIES_COLUMN_VALUE | SERIES_COLUMN_ROWID)
                    && constraint.is_usable()
                {
                    match op {
                        IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ
                        | IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_IS => {
                            idx_num |= QueryPlanFlags::EQ;
                            idx_num &= !(QueryPlanFlags::GE
                                | QueryPlanFlags::GT
                                | QueryPlanFlags::LE
                                | QueryPlanFlags::LT);
                            a_idx[5] = Some(i);
                            a_idx[6] = None;
                            start_seen = true;
                        }
                        IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GE
                            if !idx_num.contains(QueryPlanFlags::EQ) =>
                        {
                            idx_num |= QueryPlanFlags::GE;
                            idx_num &= !QueryPlanFlags::GT;
                            a_idx[5] = Some(i);
                            start_seen = true;
                        }
                        IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GT
                            if !idx_num.contains(QueryPlanFlags::EQ) =>
                        {
                            idx_num |= QueryPlanFlags::GT;
                            idx_num &= !QueryPlanFlags::GE;
                            a_idx[5] = Some(i);
                            start_seen = true;
                        }
                        IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LE
                            if !idx_num.contains(QueryPlanFlags::EQ) =>
                        {
                            idx_num |= QueryPlanFlags::LE;
                            idx_num &= !QueryPlanFlags::LT;
                            a_idx[6] = Some(i);
                        }
                        IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LT
                            if !idx_num.contains(QueryPlanFlags::EQ) =>
                        {
                            idx_num |= QueryPlanFlags::LT;
                            idx_num &= !QueryPlanFlags::LE;
                            a_idx[6] = Some(i);
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let (
                i_col,  /* 0 for start, 1 for stop, 2 for step */
                i_mask, /* bitmask for those column */
            ) = match column {
                SERIES_COLUMN_START => (0, QueryPlanFlags::START),
                SERIES_COLUMN_STOP => (1, QueryPlanFlags::STOP),
                SERIES_COLUMN_STEP => (2, QueryPlanFlags::STEP),
                _ => {
                    unreachable!()
                }
            };
            if i_col == 0 && op == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                start_seen = true;
            }
            if !constraint.is_usable() {
                unusable_mask |= i_mask;
            } else if op == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                idx_num |= i_mask;
                a_idx[i_col] = Some(i);
            }
        }
        if let Some(order_by) = info.order_bys().next() {
            if matches!(order_by.column(), SERIES_COLUMN_VALUE | SERIES_COLUMN_ROWID) {
                if order_by.is_order_by_desc() {
                    idx_num |= QueryPlanFlags::DESC;
                } else {
                    idx_num |= QueryPlanFlags::ASC;
                }
                info.set_order_by_consumed(true);
            } else {
                idx_num &= !(QueryPlanFlags::LIMIT | QueryPlanFlags::OFFSET);
                a_idx[3] = None;
                a_idx[4] = None;
            }
        }
        // TODO Validate Some(0) vs None
        if a_idx[3].is_none() {
            // Ignore OFFSET if LIMIT is omitted
            idx_num &= !(QueryPlanFlags::LIMIT | QueryPlanFlags::OFFSET);
            a_idx[4] = None;
        }
        // Number of arguments that SeriesTabCursor::filter expects
        let mut n_arg = 0;
        for j in a_idx.iter().flatten() {
            n_arg += 1;
            let mut constraint_usage = info.constraint_usage(*j);
            constraint_usage.set_argv_index(n_arg);
            constraint_usage.set_omit(true);
        }
        if !start_seen {
            return Err(Error::ModuleError(
                "first argument to \"generate_series()\" missing or unusable".to_owned(),
            ));
        }
        if !(unusable_mask & !idx_num).is_empty() {
            return Ok(false);
        }
        if idx_num.contains(QueryPlanFlags::BOTH) {
            // Both start= and stop= boundaries are available.
            info.set_estimated_cost(f64::from(
                2 - u8::from(idx_num.contains(QueryPlanFlags::STEP)),
            ));
            info.set_estimated_rows(1000);
        } else if idx_num.contains(QueryPlanFlags::START | QueryPlanFlags::LIMIT) {
            // We have start= and LIMIT
            info.set_estimated_rows(2500);
        } else {
            // If either boundary is missing, we have to generate a huge span
            // of numbers.  Make this case very expensive so that the query
            // planner will work hard to avoid it.
            info.set_estimated_rows(2_147_483_647);
        }
        info.set_idx_num(idx_num.bits());
        info.set_idx_flags(IndexFlags::SQLITE_INDEX_SCAN_HEX);
        Ok(true)
    }

    fn open(&self) -> Result<SeriesTabCursor> {
        Ok(SeriesTabCursor::default())
    }
}

/// A cursor for the Series virtual table
#[derive(Default)]
#[repr(C)]
struct SeriesTabCursor {
    /// Base class. Must be first
    base: ffi::sqlite3_vtab_cursor,
    /// Original starting value ("start")
    o_base: i64,
    /// Original terminal value ("stop")
    o_term: i64,
    /// Original step value
    o_step: i64,
    /// Starting value to actually use
    i_base: i64,
    /// Terminal value to actually use
    term: i64,
    /// The step size
    step: u64,
    /// Current value
    value: i64,
    /// iStep is really negative
    desc: bool,
    /// True if stepped past last element
    done: bool,
    /// There exists a limit clause
    limit: bool,
}
impl SeriesTabCursor {
    fn no_rows(&mut self) -> Result<()> {
        self.i_base = 0;
        self.term = 0;
        self.step = 1;
        self.desc = false;
        self.done = true;
        Ok(())
    }

    fn min_max(&mut self, idx_num: QueryPlanFlags, args: &mut Args<'_>) -> Result<bool> {
        const NO_ROWS: Result<bool, Error> = Ok(true);
        if idx_num.intersects(
            QueryPlanFlags::EQ
                | QueryPlanFlags::GE
                | QueryPlanFlags::GT
                | QueryPlanFlags::LE
                | QueryPlanFlags::LT,
        ) {
            let (mut min, mut max) = (i64::MIN, i64::MAX);
            if idx_num.contains(QueryPlanFlags::EQ) {
                let (arg, i) = args.raw();
                if is_text_or_blob(arg) {
                    return NO_ROWS;
                } else if arg.numeric_type() == Type::Real {
                    let r: f64 = arg.get(i)?;
                    if r == r.ceil() && r >= i64::MIN as f64 && r < i64::MAX as f64 {
                        min = real_to_i64(r);
                    } else {
                        return NO_ROWS;
                    }
                } else {
                    min = arg.get(i)?;
                }
                max = min;
            } else {
                if idx_num.intersects(QueryPlanFlags::GT | QueryPlanFlags::GE) {
                    let (arg, i) = args.raw();
                    if is_text_or_blob(arg) {
                        return NO_ROWS;
                    } else if arg.numeric_type() == Type::Real {
                        let r: f64 = arg.get(i)?;
                        if r < i64::MIN as f64 {
                            min = i64::MIN;
                        } else if r >= i64::MAX as f64 {
                            return NO_ROWS;
                        } else {
                            min = real_to_i64(r.ceil());
                            if idx_num.contains(QueryPlanFlags::GT) && r == r.ceil() {
                                if min == i64::MAX {
                                    return NO_ROWS;
                                }
                                min += 1;
                            }
                        }
                    } else {
                        min = arg.get(i)?;
                        if idx_num.contains(QueryPlanFlags::GT) {
                            if min == i64::MAX {
                                return NO_ROWS;
                            }
                            min += 1;
                        }
                    }
                }
                if idx_num.intersects(QueryPlanFlags::LT | QueryPlanFlags::LE) {
                    let (arg, i) = args.raw();
                    if is_text_or_blob(arg) {
                        // No upper bound
                    } else if arg.numeric_type() == Type::Real {
                        let r: f64 = arg.get(i)?;
                        if r >= i64::MAX as f64 {
                            max = i64::MAX;
                        } else if r < i64::MIN as f64 {
                            return NO_ROWS;
                        } else {
                            max = real_to_i64(r.floor());
                            if idx_num.contains(QueryPlanFlags::LT) && r == r.floor() {
                                if max == i64::MIN {
                                    return NO_ROWS;
                                }
                                max -= 1;
                            }
                        }
                    } else {
                        max = arg.get(i)?;
                        if idx_num.contains(QueryPlanFlags::LT) {
                            if max == i64::MIN {
                                return NO_ROWS;
                            }
                            max -= 1;
                        }
                    }
                }
                if min > max {
                    return NO_ROWS;
                }
            }
            // Try to reduce the range of values to be generated based on
            // constraints on the "value" column.
            if !self.desc {
                if self.i_base < min {
                    let span = span64(min, self.i_base);
                    self.i_base = add64(self.i_base, (span / self.step) * self.step);
                    if self.i_base < min {
                        if self.i_base > sub64(i64::MAX, self.step) {
                            return NO_ROWS;
                        }
                        self.i_base = add64(self.i_base, self.step);
                    }
                }
                if self.term > max {
                    self.term = max;
                }
            } else {
                if self.i_base > max {
                    let span = span64(self.i_base, max);
                    self.i_base = sub64(self.i_base, (span / self.step) * self.step);
                    if self.i_base > max {
                        if self.i_base < add64(i64::MIN, self.step) {
                            return NO_ROWS;
                        }
                        self.i_base = sub64(self.i_base, self.step);
                    }
                }
                if self.term < min {
                    self.term = min;
                }
            }
        }
        Ok(false)
    }

    // Return the number of steps between pCur->iBase and pCur->iTerm if
    // the step width is pCur->iStep.
    fn steps(&self) -> u64 {
        if self.desc {
            debug_assert!(self.i_base >= self.term);
            span64(self.i_base, self.term) / self.step
        } else {
            debug_assert!(self.i_base <= self.term);
            span64(self.term, self.i_base) / self.step
        }
    }
}

fn is_text_or_blob(arg: &RawValue) -> bool {
    matches!(arg.data_type(), Type::Blob | Type::Text)
}
fn real_to_i64(r: f64) -> i64 {
    r as i64
}

#[inline]
fn span64(a: i64, b: i64) -> u64 {
    debug_assert!(a >= b);
    a.abs_diff(b)
}
#[inline]
fn add64(a: i64, b: u64) -> i64 {
    a.saturating_add_unsigned(b)
}
#[inline]
fn sub64(a: i64, b: u64) -> i64 {
    a.saturating_sub_unsigned(b)
}

unsafe impl VTabCursor for SeriesTabCursor {
    fn filter<'a>(
        &mut self,
        idx_num: c_int,
        _idx_str: Option<&CStr>,
        args: &'a mut Filters<'a>,
    ) -> Result<()> {
        // If any constraints have a NULL value, then return no rows.
        for arg in args.iter() {
            if arg.data_type() == Type::Null {
                return self.no_rows();
            }
        }
        // Capture the three HIDDEN parameters to the virtual table and insert
        // default values for any parameters that are omitted.
        let idx_num = QueryPlanFlags::from_bits_truncate(idx_num);
        let mut args = Args(args, 0);
        self.o_base = if idx_num.contains(QueryPlanFlags::START) {
            args.get()?
        } else {
            0
        };
        self.o_term = if idx_num.contains(QueryPlanFlags::STOP) {
            args.get()?
        } else {
            0xffff_ffff
        };
        self.o_step = if idx_num.contains(QueryPlanFlags::STEP) {
            match args.get()? {
                0 => 1,
                v => v,
            }
        } else {
            1
        };
        // If there are constraints on the value column but there are
        // no constraints on  the start, stop, and step columns, then
        // initialize the default range to be the entire range of 64-bit signed
        // integers.  This range will contracted by the value column constraints
        // further below.
        if !idx_num.intersects(QueryPlanFlags::START | QueryPlanFlags::STEP)
            && idx_num.intersects(QueryPlanFlags::EQ | QueryPlanFlags::GE | QueryPlanFlags::GT)
        {
            self.o_base = i64::MIN;
        }
        if !idx_num.intersects(QueryPlanFlags::STOP | QueryPlanFlags::STEP)
            && idx_num.intersects(QueryPlanFlags::EQ | QueryPlanFlags::LE | QueryPlanFlags::LT)
        {
            self.o_term = i64::MAX;
        }
        self.i_base = self.o_base;
        self.term = self.o_term;
        self.step = self.o_step.unsigned_abs();
        self.desc = self.o_step < 0;
        if !self.desc && self.i_base > self.term {
            return self.no_rows();
        }
        if self.desc && self.i_base < self.term {
            return self.no_rows();
        }
        // Extract the LIMIT and OFFSET values, but do not apply them yet.
        // The range must first be constrained by the limits on value.
        let (mut limit, mut offset) = (0i64, 0i64);
        if idx_num.contains(QueryPlanFlags::LIMIT) {
            limit = args.get()?;
            if idx_num.contains(QueryPlanFlags::OFFSET) {
                offset = args.get()?;
            }
            if limit > 0 {
                self.limit = true;
            }
        }
        // Narrow the range of iMin and iMax (the minimum and maximum outputs)
        // based on equality and inequality constraints on the "value" column.
        //
        // The "value" column has no affinity, so a TEXT or BLOB operand X is
        // not converted into a number.  Every INTEGER is less than any TEXT
        // or BLOB, so "value=X", "value>X" and "value>=X" are never true and
        // "value<X" and "value<=X" are always true.  The type must be checked
        // before sqlite3_value_numeric_type(), which would convert a TEXT
        // value such as '3' into a number.
        if self.min_max(idx_num, &mut args)? {
            return self.no_rows();
        }

        // Adjust iTerm so that it is exactly the last value of the series.
        if !self.desc {
            if self.i_base > self.term {
                return self.no_rows();
            }
            self.term = sub64(self.term, span64(self.term, self.i_base) % self.step);
        } else {
            if self.i_base < self.term {
                return self.no_rows();
            }
            self.term = add64(self.term, span64(self.i_base, self.term) % self.step);
        }
        // Transform the series generator to output values in the requested
        // order.
        if (idx_num.contains(QueryPlanFlags::DESC) && !self.desc)
            || (idx_num.contains(QueryPlanFlags::ASC) && self.desc)
        {
            (self.i_base, self.term) = (self.term, self.i_base);
            self.desc = !self.desc;
        }
        // Apply LIMIT and OFFSET constraints, if any
        debug_assert_ne!(self.step, 0);
        if idx_num.contains(QueryPlanFlags::LIMIT) {
            if offset > 0 {
                let offset = offset as u64;
                if self.steps() < offset {
                    return self.no_rows();
                } else if self.desc {
                    self.i_base = sub64(self.i_base, self.step * offset);
                } else {
                    self.i_base = add64(self.i_base, self.step * offset);
                }
            }
            if limit >= 0 && self.steps() > (limit as u64) {
                self.term = add64(self.i_base, (limit as u64 - 1) * self.step);
            }
        }
        self.value = self.i_base;
        self.done = false;
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        if self.value == self.term {
            self.done = true;
        } else if self.desc {
            self.value = sub64(self.value, self.step);
            debug_assert!(self.value >= self.term || self.limit);
        } else {
            self.value = add64(self.value, self.step);
            debug_assert!(self.value <= self.term || self.limit);
        }
        Ok(())
    }

    fn eof(&self) -> bool {
        self.done
    }

    fn column(&self, ctx: &mut Context, i: c_int) -> Result<()> {
        let x = match i {
            SERIES_COLUMN_START => self.o_base,
            SERIES_COLUMN_STOP => self.o_term,
            SERIES_COLUMN_STEP => self.o_step,
            _ => self.value,
        };
        ctx.set_result(x)
    }

    fn rowid(&self) -> Result<i64> {
        Ok(self.value)
    }
}

struct Args<'a>(&'a mut Filters<'a>, usize);
impl Args<'_> {
    fn get<T: FromSql>(&mut self) -> Result<T> {
        let v = self.0.get(self.1);
        self.1 += 1;
        v
    }

    fn raw(&mut self) -> (&mut RawValue, usize) {
        let r = (&mut self.0[self.1], self.1);
        self.1 += 1;
        r
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    use fallible_iterator::FallibleIterator as _;
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::vtab::series;
    use crate::{Connection, OptionalExtension as _, Result};

    #[test]
    fn test_series_module() -> Result<()> {
        let db = Connection::open_in_memory()?;
        series::load_module(&db)?;

        let tests = vec![
            (
                c"SELECT value FROM generate_series(0,20,5)",
                vec![0, 5, 10, 15, 20],
            ),
            (
                c"SELECT value FROM generate_series WHERE start=1 AND stop=9 AND step=2",
                vec![1, 3, 5, 7, 9],
            ),
            (
                c"SELECT value FROM generate_series(0) LIMIT 5",
                vec![0, 1, 2, 3, 4],
            ),
            (
                c"SELECT value FROM generate_series(0,32,5) ORDER BY value DESC",
                vec![30, 25, 20, 15, 10, 5, 0],
            ),
            (
                c"SELECT value FROM generate_series(0,32,5) ORDER BY rowid DESC LIMIT 3",
                vec![30, 25, 20],
            ),
            (
                c"SELECT value
                FROM generate_series(9223372036854775807,-9223372036854775808,-9223372036854775808)
                ORDER BY value ASC",
                vec![-1, i64::MAX],
            ),
            (
                c"SELECT value FROM generate_series(60,73,6) WHERE value=66",
                vec![66],
            ),
            (
                c"SELECT value
                FROM generate_series(-9223372036854775808, 9223372036854775807, 2)
                WHERE value BETWEEN 1 AND 5;",
                vec![2, 4],
            ),
            (c"SELECT * FROM generate_series(0,0,0);", vec![0]),
            (
                c"SELECT value FROM generate_series(9223372036854775805,9223372036854775807)
                 WHERE value<9223372036854775807.0
                 LIMIT 3",
                vec![i64::MAX - 2, i64::MAX - 1, i64::MAX],
            ),
            (
                c"SELECT value FROM generate_series(-9223372036854775808,1)
                 WHERE value>=-9223372036854775808.0
                 LIMIT 3",
                vec![i64::MIN, i64::MIN + 1, i64::MIN + 2],
            ),
        ];

        for (sql, expected) in tests {
            let mut s = db.prepare(sql)?;
            let series: Vec<i64> = s.query([])?.map(|r| r.get(0)).collect()?;
            assert_eq!(expected, series);
        }

        Ok(())
    }

    #[test]
    fn empty() -> Result<()> {
        let db = Connection::open_in_memory()?;
        series::load_module(&db)?;

        let tests = vec![
            c"SELECT value FROM generate_series(NULL)",
            c"SELECT value FROM generate_series(5,NULL)",
            c"SELECT value FROM generate_series(5,10,NULL)",
            c"SELECT value FROM generate_series(NULL,10,2)",
            c"SELECT value FROM generate_series(5,NULL,2)",
            c"SELECT value FROM generate_series(NULL) ORDER BY value DESC",
            c"SELECT value FROM generate_series(0,-1)",
            c"SELECT value FROM generate_series() WHERE value BETWEEN 10 AND 5",
            c"SELECT value FROM generate_series(5,10,2) LIMIT 1 OFFSET 5",
            c"SELECT value FROM generate_series(-9223372036854775808,+9223372036854775807)
   WHERE value>9223372036854775807",
            c"SELECT value FROM generate_series(-9223372036854775808,+9223372036854775807)
   WHERE value<-9223372036854775808",
            c"SELECT value FROM generate_series(-9223372036854775808,
  -9223372036854775806) WHERE value < CAST(-9223372036854775808 AS REAL)",
            c"SELECT value FROM generate_series(9223372036854775805,
  9223372036854775807) WHERE value >= CAST(9223372036854775807 AS REAL)",
            c"SELECT value FROM generate_series(1,10) WHERE value=5.5",
            c"SELECT value FROM generate_series(9223372036854775807,
                                -9223372036854775808,
                                -9223372036854775808)
             LIMIT 100 OFFSET 9223372036854775807",
            c"SELECT value FROM generate_series(-9223372036854775808,+9223372036854775807)
   WHERE value=9.2234e18",
            c"SELECT value FROM generate_series(-9223372036854775808,+9223372036854775807)
   WHERE value=-9.2234e18",
            c"SELECT value FROM generate_series(1,10) WHERE value='3'",
            c"SELECT value FROM generate_series(1,10) WHERE value>='3'",
            c"SELECT value FROM generate_series(1,10) WHERE value>'3.5'",
            c"SELECT value FROM generate_series(1) WHERE value>1e19",
        ];
        for test in tests {
            let series = db.one_column::<i64, _, _>(test, []).optional()?;
            assert_eq!(None, series);
        }

        Ok(())
    }
}
