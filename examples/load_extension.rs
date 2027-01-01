//! Ensure `loadable_extension.rs` works.

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};

use rusqlite::{Connection, DEFAULT_NAME, Result};

fn main() -> Result<()> {
    let db = Connection::open_in_memory()?;

    unsafe {
        db.load_extension_enable()?;
        db.load_extension(
            format!("target/debug/examples/{DLL_PREFIX}loadable_extension{DLL_SUFFIX}"),
            DEFAULT_NAME,
        )?;
        db.load_extension_disable()?;
    }

    let str = db.query_row(c"SELECT rusqlite_test_function()", [], |row| {
        row.get::<_, String>(0)
    })?;
    assert_eq!(&str, "Rusqlite extension loaded correctly!");
    Ok(())
}
