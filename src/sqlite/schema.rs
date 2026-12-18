use rusqlite::Connection;

use crate::error::{Error, Result};

pub(crate) use crate::sql::VERSION;
use crate::sql::{DDL, SECTOR_TABLES, V1_TO_V2, V2_TABLES};

/// Creates the schema on a fresh file; refuses files written by a newer version.
pub fn init(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found > VERSION {
        return Err(Error::SchemaTooNew(found));
    }
    if found == 0 {
        let tx = conn.transaction()?;
        tx.execute_batch(DDL)?;
        tx.execute_batch(V2_TABLES)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    } else if found == 1 {
        // One transaction: an upgrade that fails leaves the file as it was.
        let tx = conn.transaction()?;
        tx.execute_batch(V1_TO_V2)?;
        tx.execute_batch(V2_TABLES)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    }
    conn.execute_batch(SECTOR_TABLES)?;
    Ok(())
}
