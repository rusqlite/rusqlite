//! Generate series virtual table.
//!
//! Port of C [generate series
//! "function"](https://sqlite.org/src/file/ext/misc/series.c):
//! `https://www.sqlite.org/series.html`
use std::borrow::Cow;
use std::ffi::{CStr, c_int};

use crate::ffi;
use crate::types::Type;
use crate::vtab::{
    Context, Filters, IndexConstraintOp, IndexInfo, Module, VTab, VTabConfig, VTabConnection,
    VTabCursor,
};
use crate::{Connection, Error, Result};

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
        // start = $value  -- constraint exists
        const START = 1;
        // stop = $value   -- constraint exists
        const STOP  = 2;
        // step = $value   -- constraint exists
        const STEP  = 4;
        // output in descending order
        const DESC  = 8;
        // output in ascending order
        const ASC  = 16;
        // LIMIT is available
        const LIMIT = 32;
        // OFFSET is available
        const OFFSET = 64;
        // value = $value
        const VALUE_EQ = 128;
        // value >= $value
        const VALUE_GE = 256;
        // value > $value
        const VALUE_GT = 512;
        // value <= $value
        const VALUE_LE = 4096;
        // value < $value
        const VALUE_LT = 8192;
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
        let mut idx_num: QueryPlanFlags = QueryPlanFlags::empty();
        let mut unusable_mask: QueryPlanFlags = QueryPlanFlags::empty();
        let mut a_idx: [Option<usize>; 7] = [None; 7];
        let mut start_seen = false;

        for (i, constraint) in info.constraints().enumerate() {
            let column = constraint.column();
            let operator = constraint.operator();
            if matches!(
                operator,
                IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIMIT
                    | IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_OFFSET
            ) {
                if constraint.is_usable() {
                    if operator == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LIMIT {
                        idx_num |= QueryPlanFlags::LIMIT;
                        a_idx[3] = Some(i);
                    } else {
                        idx_num |= QueryPlanFlags::OFFSET;
                        a_idx[4] = Some(i);
                    }
                }
                continue;
            }

            if column < SERIES_COLUMN_START {
                if !constraint.is_usable()
                    || !matches!(column, SERIES_COLUMN_VALUE | SERIES_COLUMN_ROWID)
                {
                    continue;
                }
                let arg_idx = match operator {
                    IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ
                    | IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_IS => {
                        idx_num &= !(QueryPlanFlags::VALUE_GE
                            | QueryPlanFlags::VALUE_GT
                            | QueryPlanFlags::VALUE_LE
                            | QueryPlanFlags::VALUE_LT);
                        idx_num |= QueryPlanFlags::VALUE_EQ;
                        a_idx[5] = Some(i);
                        a_idx[6] = None;
                        5
                    }
                    IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GE => {
                        if idx_num.contains(QueryPlanFlags::VALUE_EQ) {
                            continue;
                        }
                        idx_num &= !QueryPlanFlags::VALUE_GT;
                        idx_num |= QueryPlanFlags::VALUE_GE;
                        5
                    }
                    IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_GT => {
                        if idx_num.contains(QueryPlanFlags::VALUE_EQ) {
                            continue;
                        }
                        idx_num &= !QueryPlanFlags::VALUE_GE;
                        idx_num |= QueryPlanFlags::VALUE_GT;
                        5
                    }
                    IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LE => {
                        if idx_num.contains(QueryPlanFlags::VALUE_EQ) {
                            continue;
                        }
                        idx_num &= !QueryPlanFlags::VALUE_LT;
                        idx_num |= QueryPlanFlags::VALUE_LE;
                        6
                    }
                    IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_LT => {
                        if idx_num.contains(QueryPlanFlags::VALUE_EQ) {
                            continue;
                        }
                        idx_num &= !QueryPlanFlags::VALUE_LE;
                        idx_num |= QueryPlanFlags::VALUE_LT;
                        6
                    }
                    _ => continue,
                };
                a_idx[arg_idx] = Some(i);
                if arg_idx == 5 {
                    start_seen = true;
                }
                continue;
            }

            let (i_col, i_mask) = match column {
                SERIES_COLUMN_START => (0, QueryPlanFlags::START),
                SERIES_COLUMN_STOP => (1, QueryPlanFlags::STOP),
                SERIES_COLUMN_STEP => (2, QueryPlanFlags::STEP),
                _ => continue,
            };
            if i_col == 0 && operator == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                start_seen = true;
            }
            if !constraint.is_usable() {
                unusable_mask |= i_mask;
            } else if operator == IndexConstraintOp::SQLITE_INDEX_CONSTRAINT_EQ {
                idx_num |= i_mask;
                a_idx[i_col] = Some(i);
            }
        }

        if info.num_of_order_by() > 0 {
            let order_by = info.order_bys().next().expect("order-by count checked");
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
        if a_idx[3].is_none() {
            idx_num &= !QueryPlanFlags::OFFSET;
            a_idx[4] = None;
        }

        let mut n_arg = 0;
        for (i, j) in a_idx.iter().enumerate() {
            let Some(j) = j else {
                continue;
            };
            n_arg += 1;
            let mut constraint_usage = info.constraint_usage(*j);
            constraint_usage.set_argv_index(n_arg);
            constraint_usage.set_omit(true);
            if i < 3 {
                debug_assert_eq!(Ok("BINARY"), info.collation(*j));
            }
        }

        if !start_seen {
            return Err(Error::SqliteFailure(
                ffi::Error::new(ffi::SQLITE_ERROR),
                Some("first argument to \"generate_series()\" missing or unusable".to_owned()),
            ));
        }
        if !(unusable_mask & !idx_num).is_empty() {
            return Ok(false);
        }
        if idx_num.contains(QueryPlanFlags::BOTH) {
            info.set_estimated_cost(if idx_num.contains(QueryPlanFlags::STEP) {
                1.0
            } else {
                2.0
            });
            info.set_estimated_rows(1000);
        } else if idx_num.contains(QueryPlanFlags::START | QueryPlanFlags::LIMIT) {
            info.set_estimated_rows(2500);
        } else {
            info.set_estimated_rows(2_147_483_647);
        }
        info.set_idx_num(idx_num.bits());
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
    /// True to count down rather than up
    is_desc: bool,
    /// Current value ("value")
    value: i64,
    /// Original start, stop, and step values reported by hidden columns.
    original_start: i64,
    original_stop: i64,
    original_step: i64,
    /// Inclusive endpoints and positive step used to generate values.
    range_start: i64,
    term: i64,
    step: u64,
    /// True once the cursor is past its final value.
    done: bool,
}

unsafe impl VTabCursor for SeriesTabCursor {
    fn filter(
        &mut self,
        idx_num: c_int,
        _idx_str: Option<&CStr>,
        args: &Filters<'_>,
    ) -> Result<()> {
        let idx_num = QueryPlanFlags::from_bits_truncate(idx_num);
        let mut i = 0;
        for arg in args.iter() {
            if arg.data_type() == Type::Null {
                self.done = true;
                return Ok(());
            }
        }

        self.original_start = if idx_num.contains(QueryPlanFlags::START) {
            let value = argument_as_i64(args, i);
            i += 1;
            value
        } else {
            0
        };
        self.original_stop = if idx_num.contains(QueryPlanFlags::STOP) {
            let value = argument_as_i64(args, i);
            i += 1;
            value
        } else {
            0xffff_ffff
        };
        self.original_step = if idx_num.contains(QueryPlanFlags::STEP) {
            let value = argument_as_i64(args, i);
            i += 1;
            if value == 0 { 1 } else { value }
        } else {
            1
        };
        if idx_num.intersects(
            QueryPlanFlags::VALUE_EQ | QueryPlanFlags::VALUE_GE | QueryPlanFlags::VALUE_GT,
        ) && !idx_num.intersects(QueryPlanFlags::START | QueryPlanFlags::STEP)
        {
            self.original_start = i64::MIN;
        }
        if idx_num.intersects(
            QueryPlanFlags::VALUE_EQ | QueryPlanFlags::VALUE_LE | QueryPlanFlags::VALUE_LT,
        ) && !idx_num.intersects(QueryPlanFlags::STOP | QueryPlanFlags::STEP)
        {
            self.original_stop = i64::MAX;
        }
        self.range_start = self.original_start;
        self.term = self.original_stop;
        self.step = self.original_step.unsigned_abs();
        self.is_desc = self.original_step < 0;

        if (!self.is_desc && self.range_start > self.term)
            || (self.is_desc && self.range_start < self.term)
        {
            self.done = true;
            return Ok(());
        }

        let limit = if idx_num.contains(QueryPlanFlags::LIMIT) {
            let value = argument_as_i64(args, i);
            i += 1;
            Some(value)
        } else {
            None
        };
        let offset = if idx_num.contains(QueryPlanFlags::OFFSET) {
            argument_as_i64(args, i)
        } else {
            0
        };

        let mut min_value = i64::MIN;
        let mut max_value = i64::MAX;
        if idx_num.contains(QueryPlanFlags::VALUE_EQ) {
            let Some(value) = equality_bound(args, i) else {
                self.done = true;
                return Ok(());
            };
            min_value = value;
            max_value = value;
        } else {
            if idx_num.intersects(QueryPlanFlags::VALUE_GE | QueryPlanFlags::VALUE_GT) {
                match lower_bound(args, i, idx_num.contains(QueryPlanFlags::VALUE_GT)) {
                    Some(Some(value)) => min_value = value,
                    Some(None) => {}
                    None => {
                        self.done = true;
                        return Ok(());
                    }
                }
                i += 1;
            }
            if idx_num.intersects(QueryPlanFlags::VALUE_LE | QueryPlanFlags::VALUE_LT) {
                match upper_bound(args, i, idx_num.contains(QueryPlanFlags::VALUE_LT)) {
                    Some(Some(value)) => max_value = value,
                    Some(None) => {}
                    None => {
                        self.done = true;
                        return Ok(());
                    }
                }
            }
            if min_value > max_value {
                self.done = true;
                return Ok(());
            }
        }

        if !self.is_desc {
            if self.range_start < min_value {
                let span = distance(min_value, self.range_start);
                self.range_start = add_unsigned(self.range_start, (span / self.step) * self.step);
                if self.range_start < min_value {
                    let Some(next) = add_unsigned_checked(self.range_start, self.step) else {
                        self.done = true;
                        return Ok(());
                    };
                    self.range_start = next;
                }
            }
            self.term = self.term.min(max_value);
        } else {
            if self.range_start > max_value {
                let span = distance(self.range_start, max_value);
                self.range_start =
                    subtract_unsigned(self.range_start, (span / self.step) * self.step);
                if self.range_start > max_value {
                    let Some(next) = subtract_unsigned_checked(self.range_start, self.step) else {
                        self.done = true;
                        return Ok(());
                    };
                    self.range_start = next;
                }
            }
            self.term = self.term.max(min_value);
        }

        if (!self.is_desc && self.range_start > self.term)
            || (self.is_desc && self.range_start < self.term)
        {
            self.done = true;
            return Ok(());
        }
        if !self.is_desc {
            self.term =
                subtract_unsigned(self.term, distance(self.term, self.range_start) % self.step);
        } else {
            self.term = add_unsigned(self.term, distance(self.range_start, self.term) % self.step);
        }

        if (idx_num.contains(QueryPlanFlags::DESC) && !self.is_desc)
            || (idx_num.contains(QueryPlanFlags::ASC) && self.is_desc)
        {
            std::mem::swap(&mut self.range_start, &mut self.term);
            self.is_desc = !self.is_desc;
        }

        if offset > 0 {
            let offset = offset as u64;
            if series_steps(self.range_start, self.term, self.step, self.is_desc) < offset {
                self.done = true;
                return Ok(());
            }
            let displacement = self.step * offset;
            self.range_start = if self.is_desc {
                subtract_unsigned(self.range_start, displacement)
            } else {
                add_unsigned(self.range_start, displacement)
            };
        }
        if let Some(limit) = limit.filter(|limit| *limit >= 0) {
            if limit == 0 {
                self.done = true;
                return Ok(());
            }
            let steps = series_steps(self.range_start, self.term, self.step, self.is_desc);
            if steps >= limit as u64 {
                let displacement = self.step * (limit as u64 - 1);
                self.term = if self.is_desc {
                    subtract_unsigned(self.range_start, displacement)
                } else {
                    add_unsigned(self.range_start, displacement)
                };
            }
        }
        self.value = self.range_start;
        self.done = false;
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        if self.value == self.term {
            self.done = true;
        } else if self.is_desc {
            self.value = subtract_unsigned(self.value, self.step);
        } else {
            self.value = add_unsigned(self.value, self.step);
        }
        Ok(())
    }

    fn eof(&self) -> bool {
        self.done
    }

    fn column(&self, ctx: &mut Context, i: c_int) -> Result<()> {
        let x = match i {
            SERIES_COLUMN_START => self.original_start,
            SERIES_COLUMN_STOP => self.original_stop,
            SERIES_COLUMN_STEP => self.original_step,
            _ => self.value,
        };
        ctx.set_result(x)
    }

    fn rowid(&self) -> Result<i64> {
        Ok(self.value)
    }
}

fn argument_as_i64(args: &Filters<'_>, index: usize) -> i64 {
    args[index].int64_value()
}

fn equality_bound(args: &Filters<'_>, index: usize) -> Option<i64> {
    let value = &args[index];
    match value.data_type() {
        Type::Text | Type::Blob | Type::Null => None,
        _ => match value.numeric_type_ref() {
            Type::Integer => Some(value.get::<i64>(index).unwrap_or_default()),
            Type::Real => {
                let real = value.get::<f64>(index).unwrap_or_default();
                (real.fract() == 0.0
                    && real >= i64::MIN as f64
                    && real < 9_223_372_036_854_775_808.0)
                    .then_some(real as i64)
            }
            Type::Null | Type::Text | Type::Blob => None,
        },
    }
}

fn lower_bound(args: &Filters<'_>, index: usize, exclusive: bool) -> Option<Option<i64>> {
    let value = &args[index];
    if matches!(value.data_type(), Type::Text | Type::Blob | Type::Null) {
        return None;
    }
    match value.numeric_type_ref() {
        Type::Integer => {
            let bound = value.get::<i64>(index).unwrap_or_default();
            if exclusive {
                bound.checked_add(1).map(Some)
            } else {
                Some(Some(bound))
            }
        }
        Type::Real => {
            let real = value.get::<f64>(index).unwrap_or_default();
            if real < i64::MIN as f64 {
                Some(Some(i64::MIN))
            } else if real >= 9_223_372_036_854_775_808.0 {
                None
            } else {
                let ceiling = real.ceil();
                let bound = if exclusive && real == ceiling {
                    (ceiling as i64).checked_add(1)?
                } else {
                    ceiling as i64
                };
                Some(Some(bound))
            }
        }
        Type::Null | Type::Text | Type::Blob => None,
    }
}

fn upper_bound(args: &Filters<'_>, index: usize, exclusive: bool) -> Option<Option<i64>> {
    let value = &args[index];
    if matches!(value.data_type(), Type::Text | Type::Blob) {
        return Some(None);
    }
    if value.data_type() == Type::Null {
        return None;
    }
    match value.numeric_type_ref() {
        Type::Integer => {
            let bound = value.get::<i64>(index).unwrap_or_default();
            if exclusive {
                bound.checked_sub(1).map(Some)
            } else {
                Some(Some(bound))
            }
        }
        Type::Real => {
            let real = value.get::<f64>(index).unwrap_or_default();
            if real >= 9_223_372_036_854_775_808.0 {
                Some(Some(i64::MAX))
            } else if real < i64::MIN as f64 {
                None
            } else {
                let floor = real.floor();
                let bound = if exclusive && real == floor {
                    (floor as i64).checked_sub(1)?
                } else {
                    floor as i64
                };
                Some(Some(bound))
            }
        }
        Type::Null | Type::Text | Type::Blob => None,
    }
}

fn distance(high: i64, low: i64) -> u64 {
    (i128::from(high) - i128::from(low)) as u64
}

fn add_unsigned(value: i64, increment: u64) -> i64 {
    (i128::from(value) + i128::from(increment)) as i64
}

fn add_unsigned_checked(value: i64, increment: u64) -> Option<i64> {
    (i128::from(value) + i128::from(increment)).try_into().ok()
}

fn subtract_unsigned(value: i64, decrement: u64) -> i64 {
    (i128::from(value) - i128::from(decrement)) as i64
}

fn subtract_unsigned_checked(value: i64, decrement: u64) -> Option<i64> {
    (i128::from(value) - i128::from(decrement)).try_into().ok()
}

fn series_steps(base: i64, term: i64, step: u64, descending: bool) -> u64 {
    if descending {
        distance(base, term) / step
    } else {
        distance(term, base) / step
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::ffi;
    use crate::vtab::series;
    use crate::{Connection, Result};
    use fallible_iterator::FallibleIterator as _;

    #[test]
    fn test_series_module() -> Result<()> {
        let version = unsafe { ffi::sqlite3_libversion_number() };
        if version < 3_008_012 {
            return Ok(());
        }

        let db = Connection::open_in_memory()?;
        series::load_module(&db)?;

        let mut s = db.prepare("SELECT * FROM generate_series(0,20,5)")?;

        let series = s.query_map([], |row| row.get::<_, i32>(0))?;

        let mut expected = 0;
        for value in series {
            assert_eq!(expected, value?);
            expected += 5;
        }

        let mut s =
            db.prepare("SELECT * FROM generate_series WHERE start=1 AND stop=9 AND step=2")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![1, 3, 5, 7, 9], series);
        let mut s = db.prepare("SELECT * FROM generate_series(0) LIMIT 5")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![0, 1, 2, 3, 4], series);
        let mut s = db.prepare("SELECT value FROM generate_series('2','4')")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![2, 3, 4], series);
        let mut s = db.prepare("SELECT * FROM generate_series(0,32,5) ORDER BY value DESC")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![30, 25, 20, 15, 10, 5, 0], series);
        let mut s = db.prepare("SELECT value FROM generate_series(10,0,-3)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![10, 7, 4, 1], series);

        let mut s =
            db.prepare("SELECT value FROM generate_series(0,20,5) WHERE value BETWEEN 4 AND 16")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![5, 10, 15], series);

        let mut s =
            db.prepare("SELECT value FROM generate_series(0,20,5) WHERE value > 5 AND value < 16")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![10, 15], series);

        let mut s = db.prepare("SELECT value FROM generate_series WHERE value = -10")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![-10], series);

        let mut s = db.prepare("SELECT value FROM generate_series(1,3) WHERE value < '2'")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![1, 2, 3], series);

        let mut s = db.prepare("SELECT value FROM generate_series(1,3) WHERE value >= '2'")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert!(series.is_empty());

        let mut s = db.prepare("SELECT value FROM generate_series(1,3) WHERE value > 1.5")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![2, 3], series);

        let mut s = db.prepare("SELECT value FROM generate_series(1,3) LIMIT 0")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert!(series.is_empty());

        let mut s = db.prepare(
            "SELECT value, start, stop, step FROM generate_series(0,20,5) WHERE value = 10",
        )?;
        let row = s.query_row([], |row| {
            Ok((
                row.get::<_, i32>(0)?,
                row.get::<_, i32>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, i32>(3)?,
            ))
        })?;
        assert_eq!((10, 0, 20, 5), row);

        let mut s = db.prepare(
            "SELECT value FROM generate_series(0,20,5) ORDER BY value DESC LIMIT 2 OFFSET 1",
        )?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![15, 10], series);

        let mut s =
            db.prepare("SELECT value, rowid FROM generate_series(0,20,5) WHERE rowid = 10")?;
        let row = s.query_row([], |row| Ok((row.get::<_, i32>(0)?, row.get::<_, i32>(1)?)))?;
        assert_eq!((10, 10), row);

        let mut s = db.prepare(
            "SELECT value FROM generate_series(9223372036854775807,-9223372036854775808,-9223372036854775808) ORDER BY value ASC",
        )?;
        let series: Vec<i64> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(vec![-1, i64::MAX], series);

        assert!(db.prepare("SELECT * FROM generate_series").is_err());

        let mut s = db.prepare("SELECT * FROM generate_series(NULL)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        let empty = Vec::<i32>::new();
        assert_eq!(empty, series);
        let mut s = db.prepare("SELECT * FROM generate_series(5,NULL)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(empty, series);
        let mut s = db.prepare("SELECT * FROM generate_series(5,10,NULL)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(empty, series);
        let mut s = db.prepare("SELECT * FROM generate_series(NULL,10,2)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(empty, series);
        let mut s = db.prepare("SELECT * FROM generate_series(5,NULL,2)")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(empty, series);
        let mut s = db.prepare("SELECT * FROM generate_series(NULL) ORDER BY value DESC")?;
        let series: Vec<i32> = s.query([])?.map(|r| r.get(0)).collect()?;
        assert_eq!(empty, series);

        Ok(())
    }
}
