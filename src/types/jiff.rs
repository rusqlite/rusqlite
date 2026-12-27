//! Convert some `jiff` types.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};

use crate::Result;
use crate::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, Type, ValueRef};

/// Gregorian calendar date => "YYYY-MM-DD"
impl ToSql for Date {
    #[inline]
    fn to_sql(&self, a: Assign) -> Result<()> {
        a.assign_transient_text(self.to_string())
    }
}

/// "YYYY-MM-DD" => Gregorian calendar date.
impl FromSql for Date {
    #[inline]
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()
            .and_then(|s| s.parse().map_err(FromSqlError::other))
    }
}
/// time => "HH:MM:SS.SSS"
impl ToSql for Time {
    #[inline]
    fn to_sql(&self, a: Assign) -> Result<()> {
        a.assign_transient_text(self.to_string())
    }
}

/// "HH:MM:SS.SSS" => time.
impl FromSql for Time {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()
            .and_then(|s| s.parse().map_err(FromSqlError::other))
    }
}

/// Gregorian datetime => "YYYY-MM-DDTHH:MM:SS.SSS"
impl ToSql for DateTime {
    #[inline]
    fn to_sql(&self, a: Assign) -> Result<()> {
        a.assign_transient_text(self.to_string())
    }
}

/// "YYYY-MM-DDTHH:MM:SS.SSS" => Gregorian datetime.
impl FromSql for DateTime {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()
            .and_then(|s| s.parse().map_err(FromSqlError::other))
    }
}

/// UTC time => UTC RFC3339 timestamp
/// ("YYYY-MM-DDTHH:MM:SS.SSSZ").
impl ToSql for Timestamp {
    #[inline]
    fn to_sql(&self, a: Assign) -> Result<()> {
        // a.write_text(|w| write!(w, "{}", self).map_err(Error::from)) slower
        a.assign_transient_text(self.to_string())
    }
}

/// RFC3339 ("YYYY-MM-DD HH:MM:SS.SSS[+-]HH:MM") or unix timestamp (in seconds)
/// into `Timestamp`.
impl FromSql for Timestamp {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        if value.data_type() == Type::Integer {
            return value
                .as_i64()
                .and_then(|i| Timestamp::from_second(i).map_err(FromSqlError::other));
        }
        value
            .as_str()?
            .parse::<Timestamp>()
            .map_err(FromSqlError::other)
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    use jiff::Timestamp;
    use jiff::civil::{Date, DateTime, Time};
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::{Connection, Result};

    fn checked_memory_handle() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(c"CREATE TABLE foo (t TEXT, i INTEGER AS (strftime('%s', t)), b BLOB)")?;
        Ok(db)
    }

    #[test]
    fn test_date() -> Result<()> {
        let db = checked_memory_handle()?;
        let date = Date::constant(2016, 2, 23);
        db.execute(c"INSERT INTO foo (t) VALUES (?1)", [date])?;

        let s: String = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!("2016-02-23", s);
        let t: Date = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!(date, t);

        db.execute(c"UPDATE foo set b = date(t)", [])?;
        let t: Date = db.one_column(c"SELECT b FROM foo", [])?;
        assert_eq!(date, t);

        let r: Result<Date> = db.one_column(c"SELECT '2023-02-29'", []);
        assert!(r.is_err());

        db.one_column::<Date, _, _>(c"SELECT CURRENT_DATE", [])?;
        Ok(())
    }

    #[test]
    fn test_time() -> Result<()> {
        let db = checked_memory_handle()?;
        let time = Time::constant(23, 56, 4, 0);
        db.execute(c"INSERT INTO foo (t) VALUES (?1)", [time])?;

        let s: String = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!("23:56:04", s);
        let v: Time = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!(time, v);

        db.execute(c"UPDATE foo set b = time(t)", [])?;
        let v: Time = db.one_column(c"SELECT b FROM foo", [])?;
        assert_eq!(time, v);

        let r: Result<Time> = db.one_column(c"SELECT '25:22:45'", []);
        assert!(r.is_err());

        db.one_column::<Time, _, _>(c"SELECT CURRENT_TIME", [])?;
        Ok(())
    }

    #[test]
    fn test_date_time() -> Result<()> {
        let db = checked_memory_handle()?;
        let dt = DateTime::constant(2016, 2, 23, 23, 56, 4, 0);

        db.execute(c"INSERT INTO foo (t) VALUES (?1)", [dt])?;

        let s: String = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!("2016-02-23T23:56:04", s);
        let v: DateTime = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!(dt, v);

        db.execute(c"UPDATE foo set b = datetime(t)", [])?;
        let v: DateTime = db.one_column(c"SELECT b FROM foo", [])?;
        assert_eq!(dt, v);

        let r: Result<DateTime> = db.one_column(c"SELECT '2023-02-29T00:00:00'", []);
        assert!(r.is_err());

        db.one_column::<DateTime, _, _>(c"SELECT CURRENT_TIMESTAMP", [])?;
        Ok(())
    }

    #[test]
    fn test_timestamp() -> Result<()> {
        let db = checked_memory_handle()?;
        let ts: Timestamp = "2016-02-23 23:56:04Z".parse().unwrap();

        db.execute(c"INSERT INTO foo (t) VALUES (?1)", [ts])?;

        let s: String = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!("2016-02-23T23:56:04Z", s);
        let v: Timestamp = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!(ts, v);
        let v: Timestamp = db.one_column(c"SELECT i FROM foo", [])?;
        assert_eq!(ts, v);

        let r: Result<Timestamp> = db.one_column(c"SELECT '2023-02-29T00:00:00Z'", []);
        assert!(r.is_err());

        db.one_column::<Timestamp, _, _>(c"SELECT CURRENT_TIMESTAMP || 'Z'", [])?;
        Ok(())
    }

    #[test]
    fn test_timestamp_various_formats() -> Result<()> {
        let db = Connection::open_in_memory()?;
        // Copied over from a test in `src/types/time.rs`. The format numbers
        // come from <https://sqlite.org/lang_datefunc.html>.
        let tests = vec![
            // Rfc3339
            "2013-10-07T08:23:19.123456789Z",
            "2013-10-07 08:23:19.123456789Z",
            // Format 2
            "2013-10-07 08:23Z",
            "2013-10-07 08:23+04:00",
            // Format 3
            "2013-10-07 08:23:19Z",
            "2013-10-07 08:23:19+04:00",
            // Format 4
            "2013-10-07 08:23:19.123Z",
            "2013-10-07 08:23:19.123+04:00",
            // Format 5
            "2013-10-07T08:23Z",
            "2013-10-07T08:23+04:00",
            // Format 6
            "2013-10-07T08:23:19Z",
            "2013-10-07T08:23:19+04:00",
            // Format 7
            "2013-10-07T08:23:19.123Z",
            "2013-10-07T08:23:19.123+04:00",
        ];

        for string in tests {
            let expected: Timestamp = string.parse().unwrap();
            let result: Timestamp = db.one_column(c"SELECT ?1", [string])?;
            assert_eq!(result, expected);
        }
        Ok(())
    }
}
