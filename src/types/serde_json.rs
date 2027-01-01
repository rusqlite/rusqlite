//! [`ToSql`] and [`FromSql`] implementation for JSON `Value`.
use serde_json::{Number, Value};

use crate::Result;
use crate::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};

/// Serialize JSON `Value` to text:
///
///
/// | JSON   | SQLite    |
/// |----------|---------|
/// | Null     | NULL    |
/// | Bool     | 'true' / 'false' |
/// | Number   | INT or REAL except u64 |
/// | _ | TEXT |
impl ToSql for Value {
    #[inline]
    fn to_sql(&self, a: Assign) -> Result<()> {
        match self {
            Self::Null => a.assign_null(),
            Self::Number(n) if n.is_i64() => a.assign_int(n.as_i64().unwrap()),
            Self::Number(n) if n.is_f64() => a.assign_real(n.as_f64().unwrap()),
            // _ => a.write_text(|w| serde_json::to_writer(w,
            // self).map_err(Error::from)), slower
            _ => a.assign_transient_text(serde_json::to_string(self)?),
        }
    }
}

/// Deserialize SQLite value to JSON `Value`:
///
/// | SQLite   | JSON    |
/// |----------|---------|
/// | NULL     | Null    |
/// | 'null'   | Null    |
/// | 'true'   | Bool    |
/// | 1        | Number  |
/// | 0.1      | Number  |
/// | '"text"' | String  |
/// | 'text'   | _Error_ |
/// | '[0, 1]' | Array   |
/// | '{"x": 1}' | Object  |
impl FromSql for Value {
    #[inline]
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value {
            ValueRef::Text(s) => serde_json::from_slice(s), // KO for b"text"
            ValueRef::Blob(b) => serde_json::from_slice(b),
            ValueRef::Integer(i) => Ok(Self::Number(Number::from(i))),
            ValueRef::Real(f) => {
                match Number::from_f64(f) {
                    Some(n) => Ok(Self::Number(n)),
                    _ => return Err(FromSqlError::InvalidType), // FIXME
                }
            }
            ValueRef::Null => Ok(Self::Null),
        }
        .map_err(FromSqlError::other)
    }
}

#[cfg(all(test, not(miri)))]
mod test {
    use serde_json::{Number, Value};
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    use crate::types::ToSql;
    use crate::{Connection, Result};

    fn checked_memory_handle() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(c"CREATE TABLE foo (t TEXT, b BLOB)")?;
        Ok(db)
    }

    #[test]
    fn test_json_value() -> Result<()> {
        let db = checked_memory_handle()?;

        let json = r#"{"foo": 13, "bar": "baz"}"#;
        let data: Value = serde_json::from_str(json)?;
        db.execute(
            c"INSERT INTO foo (t, b) VALUES (?1, ?2)",
            [&data as &dyn ToSql, &json.as_bytes()],
        )?;

        let t: Value = db.one_column(c"SELECT t FROM foo", [])?;
        assert_eq!(data, t);
        let b: Value = db.one_column(c"SELECT b FROM foo", [])?;
        assert_eq!(data, b);
        Ok(())
    }

    #[test]
    fn test_to_sql() -> Result<()> {
        let db = Connection::open_in_memory()?;

        let v: Option<String> = db.one_column(c"SELECT ?", [Value::Null])?;
        assert_eq!(None, v);
        let v: String = db.one_column(c"SELECT ?", [Value::Bool(true)])?;
        assert_eq!("true", v);
        let v: i64 = db.one_column(c"SELECT ?", [Value::Number(Number::from(1))])?;
        assert_eq!(1, v);
        let v: f64 = db.one_column(c"SELECT ?", [Value::Number(Number::from_f64(0.1).unwrap())])?;
        assert_eq!(0.1, v);
        let v: String = db.one_column(c"SELECT ?", [Value::String("text".to_owned())])?;
        assert_eq!("\"text\"", v);
        Ok(())
    }

    #[test]
    fn test_from_sql() -> Result<()> {
        let db = Connection::open_in_memory()?;

        let v: Value = db.one_column(c"SELECT NULL", [])?;
        assert_eq!(Value::Null, v);
        let v: Value = db.one_column(c"SELECT 'null'", [])?;
        assert_eq!(Value::Null, v);
        let v: Value = db.one_column(c"SELECT 'true'", [])?;
        assert_eq!(Value::Bool(true), v);
        let v: Value = db.one_column(c"SELECT 1", [])?;
        assert_eq!(Value::Number(Number::from(1)), v);
        let v: Value = db.one_column(c"SELECT 0.1", [])?;
        assert_eq!(Value::Number(Number::from_f64(0.1).unwrap()), v);
        let v: Value = db.one_column(c"SELECT '\"text\"'", [])?;
        assert_eq!(Value::String("text".to_owned()), v);
        let v: Result<Value> = db.one_column(c"SELECT 'text'", []);
        assert!(v.is_err());
        Ok(())
    }
}
